//! GPU probing across vendors, done at most once a second while visible.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::GpuSnapshot;

/// Minimum time between GPU probes.
const PROBE_INTERVAL: Duration = Duration::from_secs(1);

/// Root of the DRM sysfs tree.
const DRM_CLASS: &str = "/sys/class/drm";

/// Caches the last GPU reading and only re-probes while active.
pub struct Gpu {
    active: bool,
    last_probe: Option<Instant>,
    snapshot: GpuSnapshot,
    /// Cumulative `drm-engine-*` nanoseconds and the time they were read, used
    /// to estimate Intel busy time between probes.
    prev_engine_ns: Option<(u64, Instant)>,
}

impl Gpu {
    pub fn new() -> Self {
        Self {
            active: false,
            last_probe: None,
            snapshot: GpuSnapshot::default(),
            prev_engine_ns: None,
        }
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        if active {
            // Probe on the next sample instead of waiting out the interval.
            self.last_probe = None;
        }
    }

    /// Returns the latest reading, probing when due.
    pub fn sample(&mut self) -> GpuSnapshot {
        if !self.active {
            return self.snapshot.clone();
        }
        let due = self
            .last_probe
            .map(|last| last.elapsed() >= PROBE_INTERVAL)
            .unwrap_or(true);
        if due {
            let now = Instant::now();
            self.snapshot = self.probe(now);
            self.last_probe = Some(now);
        }
        self.snapshot.clone()
    }

    /// Probes the available GPU sources, cheapest first.
    ///
    /// AMD is a handful of sysfs reads, NVIDIA needs one `nvidia-smi`
    /// subprocess, and Intel walks every `/proc/<pid>/fdinfo` entry.
    fn probe(&mut self, now: Instant) -> GpuSnapshot {
        probe_amdgpu()
            .or_else(probe_nvidia)
            .or_else(|| self.probe_intel(now))
            .unwrap_or_default()
    }

    /// Intel i915/xe fallback: frequency from sysfs, busy time approximated
    /// from the `drm-engine-*` counters in fdinfo.
    fn probe_intel(&mut self, now: Instant) -> Option<GpuSnapshot> {
        let gt = card_dirs().into_iter().find_map(|card| {
            let candidates = [card.join("device/gt/gt0"), card.join("gt/gt0")];
            candidates.into_iter().find(|path| path.is_dir())
        })?;

        let driver = gt
            .ancestors()
            .find_map(|path| uevent_driver(&path.join("device")));
        let freq_mhz = read_u64(&gt.join("rps_act_freq_mhz")).map(|v| v as u32);
        let max_freq = read_u64(&gt.join("rps_max_freq_mhz")).map(|v| v as u32);

        let name = match (driver, max_freq) {
            (Some(driver), _) => format!("Intel {driver}"),
            (None, Some(max)) => format!("Intel GPU ({max} MHz max)"),
            (None, None) => "Intel GPU".to_string(),
        };

        let (vram_used, vram_total) = read_i915_meminfo(&gt);
        let usage = self.engine_usage(scan_engine_ns(), now);

        Some(GpuSnapshot {
            name,
            available: true,
            usage,
            vram_used,
            vram_total,
            temp_c: None,
            freq_mhz,
        })
    }

    /// Turns the cumulative engine nanoseconds into a busy fraction.
    ///
    /// This is an approximation: the counters are summed across every process
    /// and engine, so parallel engine work can exceed wall-clock time. The
    /// ratio is therefore clamped to `0..=1`, and the first probe reports no
    /// usage because there is no previous total to diff against.
    fn engine_usage(&mut self, total_ns: u64, now: Instant) -> Option<f32> {
        let usage = self.prev_engine_ns.map(|(prev_ns, prev_at)| {
            let elapsed_ns = now.saturating_duration_since(prev_at).as_nanos() as f64;
            if elapsed_ns <= 0.0 {
                return 0.0;
            }
            let busy_ns = total_ns.saturating_sub(prev_ns) as f64;
            (busy_ns / elapsed_ns).clamp(0.0, 1.0) as f32
        });
        self.prev_engine_ns = Some((total_ns, now));
        usage
    }
}

impl Default for Gpu {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns the `cardN` entries of `/sys/class/drm`, sorted for stable output.
fn card_dirs() -> Vec<PathBuf> {
    let mut cards = Vec::new();
    let Ok(entries) = std::fs::read_dir(DRM_CLASS) else {
        return cards;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(index) = name.strip_prefix("card") else {
            continue;
        };
        // Skip connectors such as "card0-DP-1" and non-numeric names.
        if !index.is_empty() && index.chars().all(|c| c.is_ascii_digit()) {
            cards.push(entry.path());
        }
    }
    cards.sort();
    cards
}

/// Reads a file and trims surrounding whitespace, or `None` if unreadable.
fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|content| content.trim().to_string())
}

/// Reads an unsigned integer from a file, or `None` if missing or malformed.
fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

/// Extracts `DRIVER=` from a sysfs `uevent` file.
fn uevent_driver(device: &Path) -> Option<String> {
    let content = std::fs::read_to_string(device.join("uevent")).ok()?;
    content.lines().find_map(|line| {
        line.strip_prefix("DRIVER=")
            .map(|driver| driver.trim().to_string())
            .filter(|driver| !driver.is_empty())
    })
}

/// The `hwmon` directories below a device.
fn hwmon_dirs(device: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let Ok(entries) = std::fs::read_dir(device.join("hwmon")) else {
        return dirs;
    };
    for entry in entries.flatten() {
        if entry.path().is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    dirs
}

/// First readable `temp1_input` in millidegrees, converted to Celsius.
fn read_hwmon_temp(device: &Path) -> Option<u32> {
    hwmon_dirs(device)
        .into_iter()
        .find_map(|hwmon| read_u64(&hwmon.join("temp1_input")).map(|milli| (milli / 1000) as u32))
}

/// AMD amdgpu via the `gpu_busy_percent` sysfs attribute.
fn probe_amdgpu() -> Option<GpuSnapshot> {
    for card in card_dirs() {
        let device = card.join("device");
        let Ok(raw) = std::fs::read_to_string(device.join("gpu_busy_percent")) else {
            continue;
        };

        let name = read_trimmed(&device.join("product_name"))
            .filter(|name| !name.is_empty())
            .or_else(|| uevent_driver(&device))
            .unwrap_or_else(|| "amdgpu".to_string());

        return Some(GpuSnapshot {
            name,
            available: true,
            usage: parse_amdgpu_busy(&raw),
            vram_used: read_u64(&device.join("mem_info_vram_used")),
            vram_total: read_u64(&device.join("mem_info_vram_total")),
            temp_c: read_hwmon_temp(&device),
            freq_mhz: read_trimmed(&device.join("pp_dpm_sclk"))
                .and_then(|content| parse_pp_dpm_sclk(&content)),
        });
    }
    None
}

/// NVIDIA via a single `nvidia-smi` query, only if the driver or tool exists.
fn probe_nvidia() -> Option<GpuSnapshot> {
    if !Path::new("/proc/driver/nvidia").exists() && !command_exists("nvidia-smi") {
        return None;
    }

    let output = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,clocks.sm",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    parse_nvidia_smi(&String::from_utf8_lossy(&output.stdout))
}

/// Whether an executable named `name` is on `PATH`.
fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| {
                let candidate = dir.join(name);
                candidate.is_file()
            })
        })
        .unwrap_or(false)
}

/// Sums the `drm-engine-*` nanoseconds reported in one fdinfo file.
///
/// Lines look like `drm-engine-render: 123456 ns`; keys without a `ns` value
/// (for example `drm-engine-capacity-render`) are ignored.
fn parse_fdinfo_busy(content: &str) -> u64 {
    let mut total = 0u64;
    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().starts_with("drm-engine-") {
            continue;
        }
        let mut fields = rest.split_whitespace();
        let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        if fields.next() == Some("ns") {
            total = total.saturating_add(value);
        }
    }
    total
}

/// Sums `parse_fdinfo_busy` over every process fdinfo file.
fn scan_engine_ns() -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return total;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fdinfo")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(content) = std::fs::read_to_string(fd.path()) {
                total = total.saturating_add(parse_fdinfo_busy(&content));
            }
        }
    }
    total
}

/// Parses an amdgpu `gpu_busy_percent` value into the `0..=1` range.
fn parse_amdgpu_busy(raw: &str) -> Option<f32> {
    let percent: f32 = raw.trim().parse().ok()?;
    Some((percent / 100.0).clamp(0.0, 1.0))
}

/// Parses the active (or highest) clock from an amdgpu `pp_dpm_sclk` file.
fn parse_pp_dpm_sclk(content: &str) -> Option<u32> {
    let mut active = None;
    let mut max = None;
    for line in content.lines() {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        let mut fields = rest.split_whitespace();
        let Some(token) = fields.next() else {
            continue;
        };
        let digits: String = token.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Some(mhz) = digits.parse::<u32>().ok() else {
            continue;
        };
        if line.trim_end().ends_with('*') {
            active = Some(mhz);
        }
        max = Some(max.map_or(mhz, |current: u32| current.max(mhz)));
    }
    active.or(max)
}

/// Parses the first line of `nvidia-smi --format=csv,noheader,nounits`.
///
/// Fields are name, utilization %, memory used MiB, memory total MiB,
/// temperature C and SM clock MHz. Unsupported fields such as `[N/A]` become
/// `None` instead of a made-up value.
fn parse_nvidia_smi(out: &str) -> Option<GpuSnapshot> {
    let line = out.lines().find(|line| !line.trim().is_empty())?;
    let mut fields = line.split(',').map(str::trim);

    let name = fields.next().filter(|name| !name.is_empty())?;
    let usage = parse_field::<f32>(fields.next()).map(|percent| (percent / 100.0).clamp(0.0, 1.0));
    let vram_used = parse_field::<u64>(fields.next()).map(|mib| mib.saturating_mul(1024 * 1024));
    let vram_total = parse_field::<u64>(fields.next()).map(|mib| mib.saturating_mul(1024 * 1024));
    let temp_c = parse_field::<u32>(fields.next());
    let freq_mhz = parse_field::<u32>(fields.next());

    Some(GpuSnapshot {
        name: name.to_string(),
        available: true,
        usage,
        vram_used,
        vram_total,
        temp_c,
        freq_mhz,
    })
}

/// Parses one CSV field, returning `None` for `[N/A]` or other placeholders.
fn parse_field<T: std::str::FromStr>(field: Option<&str>) -> Option<T> {
    field?.trim().parse().ok()
}

/// Reads i915 memory counters from a `meminfo` file below `gt`, if present.
fn read_i915_meminfo(gt: &Path) -> (Option<u64>, Option<u64>) {
    for candidate in [gt.join("meminfo"), gt.join("i915_meminfo")] {
        if let Ok(content) = std::fs::read_to_string(candidate) {
            return parse_i915_meminfo(&content);
        }
    }
    (None, None)
}

/// Parses `meminfo` lines such as `total: 8192 KiB` into byte counts.
fn parse_i915_meminfo(content: &str) -> (Option<u64>, Option<u64>) {
    let mut used = None;
    let mut total = None;
    for line in content.lines() {
        let mut fields = line.split_whitespace();
        let Some(key) = fields.next() else {
            continue;
        };
        let Some(value) = fields.next().and_then(|value| value.parse::<u64>().ok()) else {
            continue;
        };
        let bytes = value.saturating_mul(1024);
        match key.trim_end_matches(':') {
            "used" => used = Some(bytes),
            "total" => total = Some(bytes),
            _ => {}
        }
    }
    (used, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amdgpu_busy_is_a_fraction() {
        assert_eq!(parse_amdgpu_busy("0\n"), Some(0.0));
        assert!((parse_amdgpu_busy("42\n").unwrap() - 0.42).abs() < 1e-6);
        assert_eq!(parse_amdgpu_busy("100"), Some(1.0));
        // Out-of-range values are clamped rather than trusted.
        assert_eq!(parse_amdgpu_busy("150"), Some(1.0));
        assert_eq!(parse_amdgpu_busy("nonsense"), None);
    }

    #[test]
    fn fdinfo_sums_all_engine_nanoseconds() {
        let content = "\
pos:\t0
flags:\t02100002
mnt_id:\t23
drm-driver:\ti915
drm-pdev:\t0000:00:02.0
drm-engine-render:\t123456 ns
drm-engine-copy:\t1000 ns
drm-engine-video:\t44 ns
drm-engine-capacity-render:\t4
drm-client-id:\t7
";
        assert_eq!(parse_fdinfo_busy(content), 123456 + 1000 + 44);
    }

    #[test]
    fn fdinfo_ignores_non_engine_lines() {
        let content = "\
drm-driver:\ti915
drm-engine-capacity-render:\t4
drm-engine-render:\tnot-a-number ns
";
        assert_eq!(parse_fdinfo_busy(content), 0);
    }

    #[test]
    fn nvidia_smi_parses_the_first_line() {
        let out = "\
NVIDIA GeForce RTX 4090, 37, 2048, 24564, 55, 2520
NVIDIA GeForce RTX 4090, 99, 4096, 24564, 70, 2600
";
        let gpu = parse_nvidia_smi(out).unwrap();
        assert_eq!(gpu.name, "NVIDIA GeForce RTX 4090");
        assert!(gpu.available);
        assert!((gpu.usage.unwrap() - 0.37).abs() < 1e-6);
        assert_eq!(gpu.vram_used, Some(2048 * 1024 * 1024));
        assert_eq!(gpu.vram_total, Some(24564 * 1024 * 1024));
        assert_eq!(gpu.temp_c, Some(55));
        assert_eq!(gpu.freq_mhz, Some(2520));
    }

    #[test]
    fn nvidia_smi_keeps_unsupported_fields_empty() {
        let gpu = parse_nvidia_smi("NVIDIA GPU, [N/A], 128, 1024, [N/A], 900\n").unwrap();
        assert_eq!(gpu.name, "NVIDIA GPU");
        assert_eq!(gpu.usage, None);
        assert_eq!(gpu.vram_used, Some(128 * 1024 * 1024));
        assert_eq!(gpu.temp_c, None);
        assert_eq!(gpu.freq_mhz, Some(900));
    }

    #[test]
    fn nvidia_smi_rejects_empty_output() {
        assert!(parse_nvidia_smi("").is_none());
        assert!(parse_nvidia_smi("\n\n").is_none());
    }

    #[test]
    fn pp_dpm_sclk_prefers_the_active_clock() {
        let content = "\
0: 500Mhz
1: 1000Mhz *
2: 1500Mhz
";
        assert_eq!(parse_pp_dpm_sclk(content), Some(1000));
    }

    #[test]
    fn pp_dpm_sclk_falls_back_to_the_maximum() {
        let content = "0: 500Mhz\n1: 1500Mhz\n2: 1000Mhz\n";
        assert_eq!(parse_pp_dpm_sclk(content), Some(1500));
        assert_eq!(parse_pp_dpm_sclk("garbage"), None);
    }

    #[test]
    fn i915_meminfo_converts_kib_to_bytes() {
        let content = "\
total: 8192 KiB
used: 1024 KiB
available: 7168 KiB
";
        assert_eq!(
            parse_i915_meminfo(content),
            (Some(1024 * 1024), Some(8192 * 1024))
        );
        assert_eq!(parse_i915_meminfo(""), (None, None));
    }

    #[test]
    fn engine_usage_needs_two_samples() {
        let mut gpu = Gpu::new();
        let start = Instant::now();
        assert_eq!(gpu.engine_usage(1_000, start), None);

        // One second of wall time with 500 ms of engine time is 50% busy.
        let later = start + Duration::from_secs(1);
        let usage = gpu.engine_usage(1_000 + 500_000_000, later).unwrap();
        assert!((usage - 0.5).abs() < 1e-6);

        // Counters that go backwards never produce a negative value.
        let even_later = later + Duration::from_secs(1);
        assert_eq!(gpu.engine_usage(0, even_later), Some(0.0));
    }
}
