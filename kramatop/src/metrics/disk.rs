//! Filesystem usage, block I/O rates and drive health.
//!
//! Mounts come from `/proc/self/mounts` filtered to real filesystems and sized
//! with `statvfs`. Throughput is the aggregate of the whole block devices in
//! `/sys/block` read from `/proc/diskstats`. Health prefers cheap sysfs NVMe
//! attributes and falls back to a cached background `smartctl -A` probe.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::{DiskHealth, DiskSnapshot, DiskStorage};

/// Devices that never hold a real filesystem worth listing.
const PSEUDO_FS: &[&str] = &[
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fusectl",
    "fuse.portal",
    "hugetlbfs",
    "mqueue",
    "nsfs",
    "overlay",
    "proc",
    "pstore",
    "rpc_pipefs",
    "securityfs",
    "squashfs",
    "sysfs",
    "tracefs",
];

/// How often `smartctl` is run for drives without sysfs health attributes.
const SMART_INTERVAL: Duration = Duration::from_secs(60);

/// Parses `/proc/self/mounts` into `(device, mount point, fstype)` entries,
/// keeping real block-device filesystems and dropping duplicate devices.
pub fn parse_mounts(content: &str) -> Vec<(String, String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for line in content.lines() {
        let mut fields = line.split_whitespace();
        let (Some(device), Some(mount)) = (fields.next(), fields.next()) else {
            continue;
        };
        let Some(fs) = fields.next() else {
            continue;
        };
        if PSEUDO_FS.contains(&fs) {
            continue;
        }
        let real = device.starts_with("/dev/")
            && !device.starts_with("/dev/loop")
            && !device.starts_with("/dev/zram");
        if !real {
            continue;
        }
        if !seen.insert(device.to_string()) {
            continue;
        }
        out.push((device.to_string(), mount.to_string(), fs.to_string()));
    }
    out.sort_by_key(|(_, mount, _)| (mount != "/", mount.clone()));
    out
}

/// Runs `statvfs` on one mount point, returning total, used and available
/// bytes. Overlay and virtual filesystems return `None` when unreadable.
#[cfg(unix)]
pub fn usage(path: &str) -> Option<(u64, u64, u64)> {
    let c_path = std::ffi::CString::new(path).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let block = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let total = (stat.f_blocks as u64).saturating_mul(block);
    let free = (stat.f_bfree as u64).saturating_mul(block);
    let avail = (stat.f_bavail as u64).saturating_mul(block);
    let used = total.saturating_sub(free);
    Some((total, used, avail))
}

/// Filesystem usage is Linux/Unix-only for now; other platforms report no
/// mounts rather than failing to build.
#[cfg(not(unix))]
pub fn usage(_path: &str) -> Option<(u64, u64, u64)> {
    None
}

/// Whole-disk that owns `device`, using sysfs so `sda3` and `nvme0n1p1`
/// resolve to their parent disk instead of being treated as separate storage.
pub fn parent_disk(device: &str) -> String {
    let name = device.rsplit('/').next().unwrap_or(device);
    let Ok(path) = std::fs::canonicalize(format!("/sys/class/block/{name}")) else {
        return name.to_string();
    };
    if path.join("partition").exists()
        && let Some(parent) = path.parent()
        && let Some(disk) = parent.file_name()
    {
        return disk.to_string_lossy().into_owned();
    }
    name.to_string()
}

/// Size of a whole block device in bytes from `/sys/block/<disk>/size`.
fn disk_size(disk: &str) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/sys/block/{disk}/size")).ok()?;
    // sysfs reports 512-byte sectors regardless of the device sector size.
    text.trim().parse::<u64>().ok()?.checked_mul(512)
}

/// Reads `/proc/self/mounts` and groups the real filesystems by whole disk.
/// The disk holding `/` comes first, then the rest by name.
pub fn sample_storages() -> Vec<DiskStorage> {
    let content = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut grouped: HashMap<String, (u64, u64, u64, usize, bool)> = HashMap::new();
    for (device, mount, _fs) in parse_mounts(&content) {
        let Some((total, used, avail)) = usage(&mount) else {
            continue;
        };
        if total == 0 {
            continue;
        }
        let disk = parent_disk(&device);
        let entry = grouped.entry(disk).or_default();
        entry.0 = entry.0.saturating_add(total);
        entry.1 = entry.1.saturating_add(used);
        entry.2 = entry.2.saturating_add(avail);
        entry.3 += 1;
        entry.4 |= mount == "/";
    }
    let mut storages: Vec<(DiskStorage, bool)> = grouped
        .into_iter()
        .map(|(name, (mounted_total, used, avail, mounts, root))| {
            (
                DiskStorage {
                    total: disk_size(&name).unwrap_or(mounted_total),
                    used,
                    avail,
                    mounts,
                    name,
                },
                root,
            )
        })
        .collect();
    // The device holding `/` comes first, then the rest by name.
    storages.sort_by(|(a, a_root), (b, b_root)| match (a_root, b_root) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.cmp(&b.name),
    });
    storages.into_iter().map(|(storage, _)| storage).collect()
}

/// Parses `/proc/diskstats` into total read and written sectors for the named
/// whole disks.
pub fn parse_diskstats(content: &str, whole: &[String]) -> (u64, u64) {
    let (mut read, mut write) = (0u64, 0u64);
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 14 {
            continue;
        }
        let name = fields[2];
        if !whole.iter().any(|disk| disk == name) {
            continue;
        }
        read = read.saturating_add(fields[5].parse::<u64>().unwrap_or(0));
        write = write.saturating_add(fields[9].parse::<u64>().unwrap_or(0));
    }
    (read, write)
}

/// Whole block devices worth summing: skip loop, ram and zram devices.
fn whole_disks() -> Vec<String> {
    let mut disks = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/sys/block") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("loop")
                || name.starts_with("ram")
                || name.starts_with("zram")
                || name.starts_with("sr")
            {
                continue;
            }
            disks.push(name);
        }
    }
    disks
}

/// Health values parsed from sysfs or `smartctl -A`, all optional.
#[derive(Clone, Debug, Default, PartialEq)]
struct SmartValues {
    used_percent: Option<u8>,
    media_errors: Option<u64>,
    available_spare: Option<u8>,
    critical_warning: Option<u8>,
    temp_c: Option<u32>,
    passed: Option<bool>,
}

impl SmartValues {
    fn is_empty(&self) -> bool {
        self.used_percent.is_none()
            && self.media_errors.is_none()
            && self.available_spare.is_none()
            && self.critical_warning.is_none()
            && self.temp_c.is_none()
            && self.passed.is_none()
    }

    fn into_health(self, device: String) -> Option<DiskHealth> {
        if self.is_empty() {
            return None;
        }
        Some(DiskHealth {
            device,
            used_percent: self.used_percent,
            media_errors: self.media_errors,
            available_spare: self.available_spare,
            critical_warning: self.critical_warning,
            temp_c: self.temp_c,
            passed: self.passed,
        })
    }
}

/// Parses the attributes we show out of `smartctl -A` output.
fn parse_smartctl(output: &str) -> SmartValues {
    let mut out = SmartValues::default();
    for line in output.lines() {
        let line = line.trim();
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            match key.as_str() {
                "percentage used" => {
                    out.used_percent = value.trim_end_matches('%').trim().parse::<u8>().ok();
                }
                "media and data integrity errors" => {
                    out.media_errors = value.replace(',', "").parse::<u64>().ok();
                }
                "available spare" => {
                    out.available_spare = value
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.trim_end_matches('%').parse::<u8>().ok());
                }
                "critical warning" => {
                    out.critical_warning = value
                        .strip_prefix("0x")
                        .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                        .or_else(|| value.parse::<u8>().ok());
                }
                "temperature" => {
                    out.temp_c = value
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u32>().ok());
                }
                "smart overall-health self-assessment test result" => {
                    out.passed = Some(value.eq_ignore_ascii_case("PASSED"));
                }
                _ => {}
            }
        }
    }
    out
}

fn read_attr(device: &str, attr: &str) -> Option<String> {
    for candidate in [
        format!("/sys/block/{device}/device/{attr}"),
        format!("/sys/block/{device}/{attr}"),
    ] {
        if let Ok(text) = std::fs::read_to_string(&candidate) {
            return Some(text.trim().to_string());
        }
    }
    None
}

/// Cheap NVMe-style health attributes from sysfs, when exposed.
fn sysfs_health(device: &str) -> SmartValues {
    SmartValues {
        used_percent: read_attr(device, "percentage_used").and_then(|v| v.parse().ok()),
        media_errors: read_attr(device, "media_errors").and_then(|v| v.parse().ok()),
        available_spare: read_attr(device, "available_spare").and_then(|v| v.parse().ok()),
        critical_warning: read_attr(device, "critical_warning").and_then(|v| v.parse().ok()),
        temp_c: read_attr(device, "temperature")
            .and_then(|v| v.parse::<u32>().ok())
            .map(|milli| milli / 1000),
        passed: None,
    }
}

/// Background `smartctl` probe: one thread per sweep, results cached for a
/// minute so sampling never blocks on a slow drive.
struct SmartProbe {
    last_probe: Option<Instant>,
    pending: Option<Receiver<Vec<DiskHealth>>>,
    cached: HashMap<String, DiskHealth>,
}

impl SmartProbe {
    fn new() -> Self {
        Self {
            last_probe: None,
            pending: None,
            cached: HashMap::new(),
        }
    }

    fn poll(&mut self) -> Vec<DiskHealth> {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(values) => {
                    self.cached.clear();
                    for value in values {
                        self.cached.insert(value.device.clone(), value);
                    }
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.pending = None,
            }
        }
        self.cached.values().cloned().collect()
    }

    fn maybe_probe(&mut self, devices: &[String]) {
        if self.pending.is_some() {
            return;
        }
        let due = self
            .last_probe
            .is_none_or(|last| last.elapsed() >= SMART_INTERVAL);
        if !due || devices.is_empty() {
            return;
        }
        self.last_probe = Some(Instant::now());
        let devices = devices.to_vec();
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("kramatop-smart".into())
            .spawn(move || {
                let mut results = Vec::new();
                for device in devices {
                    let path = format!("/dev/{device}");
                    let Ok(output) = std::process::Command::new("smartctl")
                        .arg("-A")
                        .arg(&path)
                        .output()
                    else {
                        continue;
                    };
                    let text = String::from_utf8_lossy(&output.stdout);
                    if let Some(health) = parse_smartctl(&text).into_health(device) {
                        results.push(health);
                    }
                }
                let _ = tx.send(results);
            });
        self.pending = Some(rx);
    }
}

/// Persistent disk sampler owned by the procfs backend.
pub struct DiskProbe {
    prev_sectors: Option<(u64, u64)>,
    last_sample: Option<Instant>,
    disks: Vec<String>,
    smart: SmartProbe,
    read_rate: f32,
    write_rate: f32,
}

impl DiskProbe {
    pub fn new() -> Self {
        Self {
            prev_sectors: None,
            last_sample: None,
            disks: Vec::new(),
            smart: SmartProbe::new(),
            read_rate: 0.0,
            write_rate: 0.0,
        }
    }

    pub fn sample(&mut self, active: bool) -> DiskSnapshot {
        if !active {
            return DiskSnapshot::default();
        }
        let now = Instant::now();
        let elapsed = self
            .last_sample
            .map(|last| now.duration_since(last).as_secs_f32())
            .unwrap_or(0.0);
        self.last_sample = Some(now);

        let storages = sample_storages();
        let disks = whole_disks();
        if disks != self.disks {
            self.disks = disks;
            self.prev_sectors = None;
        }
        let content = std::fs::read_to_string("/proc/diskstats").unwrap_or_default();
        let (read, write) = parse_diskstats(&content, &self.disks);
        if let Some((prev_read, prev_write)) = self.prev_sectors
            && elapsed > 0.0
        {
            // `/proc/diskstats` counts 512-byte sectors.
            self.read_rate = (read.saturating_sub(prev_read) as f32 * 512.0 / elapsed).max(0.0);
            self.write_rate = (write.saturating_sub(prev_write) as f32 * 512.0 / elapsed).max(0.0);
        }
        self.prev_sectors = Some((read, write));

        let mut health: Vec<DiskHealth> = Vec::new();
        let mut need_smart = Vec::new();
        for device in &self.disks {
            let values = sysfs_health(device);
            if values.is_empty() {
                need_smart.push(device.clone());
            } else if let Some(entry) = values.into_health(device.clone()) {
                health.push(entry);
            }
        }
        self.smart.maybe_probe(&need_smart);
        for value in self.smart.poll() {
            if need_smart.contains(&value.device) {
                health.push(value);
            }
        }
        health.sort_by(|a, b| a.device.cmp(&b.device));

        DiskSnapshot {
            storages,
            read_rate: self.read_rate,
            write_rate: self.write_rate,
            health,
        }
    }
}

impl Default for DiskProbe {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts_keep_real_devices_only_and_put_root_first() {
        let content = "\
tmpfs /run tmpfs rw 0 0
/dev/sda2 /home ext4 rw 0 0
/dev/sda3 / ext4 rw 0 0
/dev/loop0 /snap/core squashfs ro 0 0
proc /proc proc rw 0 0
/dev/sda2 /bind ext4 rw 0 0
";
        let mounts = parse_mounts(content);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0], ("/dev/sda3".into(), "/".into(), "ext4".into()));
        assert_eq!(mounts[1].1, "/home");
    }

    #[test]
    fn diskstats_sums_only_whole_disks() {
        let content = "\
   8       0 sda 10 0 100 0 0 0 20 0 0 0 0
   8       1 sda1 5 0 50 0 0 0 10 0 0 0 0
   7       0 loop0 1 0 999 0 0 0 999 0 0 0 0
 259       0 nvme0n1 1 0 7 0 0 0 9 0 0 0 0
";
        let whole = vec!["sda".to_string(), "nvme0n1".to_string()];
        assert_eq!(parse_diskstats(content, &whole), (107, 29));
    }

    #[test]
    fn smartctl_parses_nvme_and_sata_fields() {
        let text = "Percentage Used: 3%\n\
Media and Data Integrity Errors: 1,234\n\
Available Spare: 100%\n\
Critical Warning: 0x00\n\
Temperature: 38 Celsius\n\
SMART overall-health self-assessment test result: PASSED\n";
        let values = parse_smartctl(text);
        assert_eq!(values.used_percent, Some(3));
        assert_eq!(values.media_errors, Some(1234));
        assert_eq!(values.available_spare, Some(100));
        assert_eq!(values.critical_warning, Some(0));
        assert_eq!(values.temp_c, Some(38));
        assert_eq!(values.passed, Some(true));

        let failed = parse_smartctl("SMART overall-health self-assessment test result: FAILED!");
        assert_eq!(failed.passed, Some(false));
    }

    #[test]
    fn empty_smart_values_produce_no_health_row() {
        assert!(SmartValues::default().into_health("sda".into()).is_none());
    }
}
