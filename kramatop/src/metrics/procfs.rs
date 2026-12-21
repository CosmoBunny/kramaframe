//! Linux `/proc` backend.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use super::gpu::Gpu;
use super::net as netmod;
use super::{
    CpuSnapshot, MemorySnapshot, Metrics, NetInterface, NetworkSnapshot, ProcessInfo,
    SystemSnapshot,
};

/// Size of a memory page reported by `/proc/<pid>/statm` (resident field).
const PAGE_SIZE: u64 = 4096;
/// Maximum number of process rows kept per sample.
const MAX_PROCESSES: usize = 256;

const PROC_STAT: &str = "/proc/stat";
const PROC_CPUINFO: &str = "/proc/cpuinfo";
const PROC_MEMINFO: &str = "/proc/meminfo";
const PROC_LOADAVG: &str = "/proc/loadavg";
const PROC_UPTIME: &str = "/proc/uptime";
const PROC_NET_DEV: &str = "/proc/net/dev";

/// hwmon chips that expose the CPU package temperature, best first.
const CPU_HWMON_NAMES: &[&str] = &["coretemp", "k10temp", "zenpower", "cpu_thermal"];

/// Cumulative CPU jiffies from one `/proc/stat` line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CpuTimes {
    /// Sum of the busy and idle fields.
    total: u64,
    /// Idle plus iowait jiffies.
    idle: u64,
}

/// One parsed `/proc/<pid>/stat` line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ProcessStat {
    pid: u32,
    comm: String,
    state: char,
    /// utime + stime, in jiffies.
    jiffies: u64,
}

/// Samples Linux system metrics from `/proc` and `/sys`.
pub struct Procfs {
    /// Previous aggregate CPU counters for the usage delta.
    prev_cpu: Option<CpuTimes>,
    /// Previous per-core CPU counters, indexed by core.
    prev_cores: Vec<CpuTimes>,
    /// Previous per-process jiffies, keyed by pid.
    prev_procs: HashMap<u32, u64>,
    /// Delta of aggregate total jiffies between the last two samples.
    total_delta: u64,
    /// Previous per-interface counters for the throughput rates.
    prev_net: Vec<(String, u64, u64)>,
    /// When the previous sample was taken, for elapsed-time rates.
    last_sample: Option<Instant>,
    /// Cached GPU reading.
    gpu: Gpu,
}

impl Procfs {
    pub fn new() -> Self {
        Self {
            prev_cpu: None,
            prev_cores: Vec::new(),
            prev_procs: HashMap::new(),
            total_delta: 0,
            prev_net: Vec::new(),
            last_sample: None,
            gpu: Gpu::new(),
        }
    }

    /// Samples `/proc/stat` and `/proc/cpuinfo`, updating the delta state.
    fn sample_cpu(&mut self) -> CpuSnapshot {
        let (aggregate, cores) = parse_proc_stat(&read_file(PROC_STAT));

        let total = match aggregate {
            Some(curr) => {
                self.total_delta = self
                    .prev_cpu
                    .map(|prev| curr.total.saturating_sub(prev.total))
                    .unwrap_or(0);
                let usage = self
                    .prev_cpu
                    .map(|prev| cpu_usage(prev, curr))
                    .unwrap_or(0.0);
                self.prev_cpu = Some(curr);
                usage
            }
            None => {
                self.total_delta = 0;
                0.0
            }
        };

        let core_usage = cores
            .iter()
            .enumerate()
            .map(|(i, &curr)| {
                self.prev_cores
                    .get(i)
                    .map(|&prev| cpu_usage(prev, curr))
                    .unwrap_or(0.0)
            })
            .collect();
        self.prev_cores = cores;

        CpuSnapshot {
            total,
            cores: core_usage,
            frequency_mhz: parse_cpuinfo_mhz(&read_file(PROC_CPUINFO)),
            temp_c: sample_temp(),
        }
    }

    /// Samples every `/proc/<pid>` entry, converting jiffies into CPU percent.
    fn sample_processes(&mut self) -> Vec<ProcessInfo> {
        let total_delta = self.total_delta;
        let mut current = HashMap::new();
        let mut processes = Vec::new();

        let Ok(entries) = std::fs::read_dir("/proc") else {
            return processes;
        };

        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };

            // The process may vanish between the two reads; skip it then.
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some(stat) = parse_process_stat(&stat) else {
                continue;
            };

            let memory = std::fs::read_to_string(format!("/proc/{pid}/statm"))
                .map(|statm| parse_statm_resident(&statm).saturating_mul(PAGE_SIZE))
                .unwrap_or(0);

            let cpu = match (self.prev_procs.get(&pid), total_delta) {
                (Some(&before), delta) if delta > 0 => {
                    let busy = stat.jiffies.saturating_sub(before);
                    ((busy as f64 / delta as f64) * 100.0).clamp(0.0, 100.0) as f32
                }
                _ => 0.0,
            };

            current.insert(pid, stat.jiffies);
            processes.push(ProcessInfo {
                pid,
                name: stat.comm,
                cpu,
                memory,
                state: stat.state,
            });
        }

        // Dropping the old map prunes pids that exited since the last sample.
        self.prev_procs = current;

        processes.sort_by(|a, b| {
            b.cpu
                .partial_cmp(&a.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.memory.cmp(&a.memory))
        });
        processes.truncate(MAX_PROCESSES);
        processes
    }
}

impl Default for Procfs {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics for Procfs {
    fn sample(&mut self) -> SystemSnapshot {
        let cpu = self.sample_cpu();
        let memory = parse_meminfo(&read_file(PROC_MEMINFO));
        let load = parse_loadavg(&read_file(PROC_LOADAVG));
        let uptime_secs = parse_uptime(&read_file(PROC_UPTIME));
        let processes = self.sample_processes();
        let net = self.sample_net();
        let gpu = self.gpu.sample();

        SystemSnapshot {
            cpu,
            memory,
            load,
            uptime_secs,
            processes,
            net,
            gpu,
        }
    }

    fn set_gpu_active(&mut self, active: bool) {
        self.gpu.set_active(active);
    }
}

impl Procfs {
    /// Per-interface totals plus rates over the time since the last sample.
    fn sample_net(&mut self) -> NetworkSnapshot {
        let now = Instant::now();
        let elapsed = self
            .last_sample
            .map(|last| now.duration_since(last).as_secs_f32())
            .unwrap_or(0.0);
        self.last_sample = Some(now);

        let current = netmod::parse_interfaces(&read_file(PROC_NET_DEV));
        let mut interfaces = Vec::with_capacity(current.len());
        let (mut rx_rate, mut tx_rate) = (0.0, 0.0);

        for &(ref name, rx, tx) in &current {
            let prev = self.prev_net.iter().find(|(n, _, _)| n == name);
            let (rx_now, tx_now) = match prev {
                Some(&(_, prx, ptx)) => (
                    netmod::rate(prx, rx, elapsed),
                    netmod::rate(ptx, tx, elapsed),
                ),
                None => (0.0, 0.0),
            };
            if name != "lo" {
                rx_rate += rx_now;
                tx_rate += tx_now;
            }
            interfaces.push(NetInterface {
                name: name.clone(),
                rx_total: rx,
                tx_total: tx,
                rx_rate: rx_now,
                tx_rate: tx_now,
            });
        }
        self.prev_net = current;

        NetworkSnapshot {
            interfaces,
            rx_rate,
            tx_rate,
        }
    }
}

/// Reads a file, returning an empty string when it is missing or unreadable.
fn read_file(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Reads a file, distinguishing a missing or empty file (`None`) from content.
fn read_optional(path: &Path) -> Option<String> {
    let content = read_file(path.to_str()?);
    (!content.is_empty()).then_some(content)
}

/// Collects `(label, raw temperature)` pairs from a sysfs class directory.
///
/// `label` is the file holding the chip or zone name (for example `name` or
/// `type`) and `temp` the file holding the millidegree reading. Entries are
/// sorted by path so the choice is stable between samples.
fn sensor_entries(base: &str, label: &str, temp: &str) -> Vec<(String, Option<String>)> {
    let Ok(dir) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = dir.flatten().map(|entry| entry.path()).collect();
    paths.sort();

    paths
        .into_iter()
        .filter_map(|path| {
            let name = read_optional(&path.join(label))?;
            let raw = read_optional(&path.join(temp));
            Some((name.trim().to_string(), raw))
        })
        .collect()
}

/// Parses a millidegree Celsius reading such as `65000` into degrees.
fn parse_temp_millidegrees(raw: &str) -> Option<f32> {
    let millidegrees: i64 = raw.trim().parse().ok()?;
    Some(millidegrees as f32 / 1000.0)
}

/// Whether a temperature is in the range a real sensor can report.
fn is_plausible_temp(temp: f32) -> bool {
    (0.0..=150.0).contains(&temp)
}

/// Picks the temperature of the first preferred CPU hwmon chip.
///
/// Chips are tried in [`CPU_HWMON_NAMES`] order, ignoring unrelated sensors
/// such as `acpitz` or battery monitors.
fn pick_hwmon_temp(entries: &[(String, Option<String>)]) -> Option<f32> {
    CPU_HWMON_NAMES.iter().find_map(|wanted| {
        entries
            .iter()
            .find(|(name, _)| name == wanted)
            .and_then(|(_, raw)| raw.as_deref())
            .and_then(parse_temp_millidegrees)
    })
}

/// Picks a thermal zone: a CPU package zone first, then any plausible zone.
fn pick_thermal_temp(entries: &[(String, Option<String>)]) -> Option<f32> {
    let temps: Vec<(&str, f32)> = entries
        .iter()
        .filter_map(|(kind, raw)| {
            let temp = raw.as_deref().and_then(parse_temp_millidegrees)?;
            Some((kind.as_str(), temp))
        })
        .collect();

    temps
        .iter()
        .find(|(kind, _)| {
            let kind = kind.to_ascii_lowercase();
            kind.contains("x86_pkg_temp") || kind.contains("cpu")
        })
        .or_else(|| temps.iter().find(|(_, temp)| is_plausible_temp(*temp)))
        .map(|&(_, temp)| temp)
}

/// Samples the CPU package temperature from hwmon, falling back to thermal.
fn sample_temp() -> Option<f32> {
    let hwmon = sensor_entries("/sys/class/hwmon", "name", "temp1_input");
    pick_hwmon_temp(&hwmon)
        .or_else(|| pick_thermal_temp(&sensor_entries("/sys/class/thermal", "type", "temp")))
}

/// Usage in `0..=1` from two cumulative counter snapshots.
fn cpu_usage(prev: CpuTimes, curr: CpuTimes) -> f32 {
    let total = curr.total.saturating_sub(prev.total);
    if total == 0 {
        return 0.0;
    }
    let idle = curr.idle.saturating_sub(prev.idle);
    let busy = total.saturating_sub(idle);
    (busy as f32 / total as f32).clamp(0.0, 1.0)
}

/// Parses one `cpu`/`cpuN` line from `/proc/stat`.
///
/// Fields are user, nice, system, idle, iowait, irq, softirq, steal
/// (guest time is already counted inside user).
fn parse_cpu_line(line: &str) -> Option<CpuTimes> {
    let mut fields = line.split_whitespace();
    let label = fields.next()?;
    if !label.starts_with("cpu") {
        return None;
    }

    let values: Vec<u64> = fields.take(8).filter_map(|v| v.parse().ok()).collect();
    if values.len() < 4 {
        return None;
    }

    let total = values.iter().copied().sum();
    let idle = values[3] + values.get(4).copied().unwrap_or(0);
    Some(CpuTimes { total, idle })
}

/// Splits `/proc/stat` into the aggregate counters and one entry per core.
fn parse_proc_stat(content: &str) -> (Option<CpuTimes>, Vec<CpuTimes>) {
    let mut aggregate = None;
    let mut cores = Vec::new();

    for line in content.lines() {
        let Some(times) = parse_cpu_line(line) else {
            continue;
        };
        // "cpu  ..." is the aggregate, "cpu0 ..." a single core.
        let label = line.split_whitespace().next().unwrap_or("");
        let rest = label.strip_prefix("cpu").unwrap_or(label);
        if rest.is_empty() {
            aggregate = Some(times);
        } else if rest.chars().all(|c| c.is_ascii_digit()) {
            cores.push(times);
        }
    }

    (aggregate, cores)
}

/// First `cpu MHz` entry of `/proc/cpuinfo`, rounded down; 0 when absent.
fn parse_cpuinfo_mhz(content: &str) -> u32 {
    for line in content.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() == "cpu MHz" {
            return value.trim().parse::<f32>().unwrap_or(0.0) as u32;
        }
    }
    0
}

/// Parses `/proc/meminfo` into byte counts.
///
/// `used` prefers `MemTotal - MemAvailable` and falls back to
/// `MemTotal - (MemFree + Buffers + Cached)` when MemAvailable is missing.
/// The reported `cached` value is `Cached + SReclaimable` (reclaimable slab is
/// really page cache), or just `Cached` when SReclaimable is absent.
fn parse_meminfo(content: &str) -> MemorySnapshot {
    let mut total = 0u64;
    let mut available = None;
    let mut free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    let mut sreclaimable = 0u64;
    let mut swap_total = 0u64;
    let mut swap_free = 0u64;

    for line in content.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(value) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let bytes = value.saturating_mul(1024);
        match key {
            "MemTotal:" => total = bytes,
            "MemAvailable:" => available = Some(bytes),
            "MemFree:" => free = bytes,
            "Buffers:" => buffers = bytes,
            "Cached:" => cached = bytes,
            "SReclaimable:" => sreclaimable = bytes,
            "SwapTotal:" => swap_total = bytes,
            "SwapFree:" => swap_free = bytes,
            _ => {}
        }
    }

    let used = match available {
        Some(available) => total.saturating_sub(available),
        None => total.saturating_sub(free.saturating_add(buffers).saturating_add(cached)),
    };

    MemorySnapshot {
        total,
        used,
        cached: cached.saturating_add(sreclaimable),
        swap_total,
        swap_used: swap_total.saturating_sub(swap_free),
    }
}

/// Parses the first three floats of `/proc/loadavg`.
fn parse_loadavg(line: &str) -> [f32; 3] {
    let mut load = [0.0f32; 3];
    for (slot, field) in load.iter_mut().zip(line.split_whitespace()) {
        *slot = field.parse().unwrap_or(0.0);
    }
    load
}

/// First field of `/proc/uptime`, in whole seconds.
fn parse_uptime(line: &str) -> u64 {
    line.split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0)
        .max(0.0) as u64
}

/// Parses `/proc/<pid>/stat`.
///
/// `comm` sits inside parentheses and may itself contain spaces or parens, so
/// it is taken between the first `(` and the last `)`.
fn parse_process_stat(line: &str) -> Option<ProcessStat> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    if close <= open {
        return None;
    }

    let pid = line[..open].trim().parse().ok()?;
    let comm = line[open + 1..close].to_string();

    // After comm: field 3 is state, then utime (14) and stime (15).
    let rest: Vec<&str> = line[close + 1..].split_whitespace().collect();
    let state = rest.first()?.chars().next()?;
    let utime: u64 = rest.get(11)?.parse().ok()?;
    let stime: u64 = rest.get(12)?.parse().ok()?;

    Some(ProcessStat {
        pid,
        comm,
        state,
        jiffies: utime.saturating_add(stime),
    })
}

/// Second field of `/proc/<pid>/statm`: resident pages.
fn parse_statm_resident(content: &str) -> u64 {
    content
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_splits_aggregate_and_cores() {
        let stat = "\
cpu  10 0 10 80 0 0 0 0 0 0
cpu0 5 0 5 40 0 0 0 0 0 0
cpu1 5 0 5 40 0 0 0 0 0 0
intr 1 2 3
";
        let (aggregate, cores) = parse_proc_stat(stat);
        assert!(aggregate.is_some());
        assert_eq!(cores.len(), 2);
    }

    #[test]
    fn cpu_line_sums_busy_and_idle() {
        let times = parse_cpu_line("cpu  10 5 8 50 3 1 2 4 0 0").unwrap();
        assert_eq!(times.total, 83);
        assert_eq!(times.idle, 53);
    }

    #[test]
    fn cpu_line_rejects_garbage() {
        assert!(parse_cpu_line("intr 12345 0 0").is_none());
        assert!(parse_cpu_line("cpu").is_none());
    }

    #[test]
    fn cpu_usage_is_a_clamped_delta_ratio() {
        let prev = CpuTimes {
            total: 100,
            idle: 40,
        };
        let curr = CpuTimes {
            total: 200,
            idle: 80,
        };
        // 60 busy out of 100 total jiffies.
        assert!((cpu_usage(prev, curr) - 0.6).abs() < 1e-6);

        // No elapsed time: no usage instead of a division by zero.
        assert_eq!(cpu_usage(prev, prev), 0.0);

        // Counters that go backwards never produce a negative or >1 value.
        assert_eq!(cpu_usage(curr, prev), 0.0);
    }

    #[test]
    fn meminfo_converts_kb_and_uses_available() {
        let content = "\
MemTotal:       2048 kB
MemFree:         512 kB
MemAvailable:   1024 kB
Buffers:         128 kB
Cached:          256 kB
SwapTotal:       512 kB
SwapFree:        128 kB
";
        let memory = parse_meminfo(content);
        assert_eq!(memory.total, 2048 * 1024);
        assert_eq!(memory.used, (2048 - 1024) * 1024);
        assert_eq!(memory.cached, 256 * 1024);
        assert_eq!(memory.swap_total, 512 * 1024);
        assert_eq!(memory.swap_used, (512 - 128) * 1024);
    }

    #[test]
    fn meminfo_adds_reclaimable_slab_to_cached() {
        let content = "\
MemTotal:       1000 kB
MemAvailable:    500 kB
Cached:          100 kB
SReclaimable:     40 kB
";
        let memory = parse_meminfo(content);
        assert_eq!(memory.cached, (100 + 40) * 1024);

        // Saturates instead of overflowing on absurd values.
        let content = "\
Cached:          10 kB
SReclaimable:    18446744073709551615 kB
";
        assert_eq!(parse_meminfo(content).cached, u64::MAX);
    }

    #[test]
    fn meminfo_falls_back_without_available() {
        let content = "\
MemTotal:       1000 kB
MemFree:         100 kB
Buffers:          50 kB
Cached:          150 kB
";
        let memory = parse_meminfo(content);
        assert_eq!(memory.total, 1000 * 1024);
        assert_eq!(memory.used, (1000 - 100 - 50 - 150) * 1024);
        // Without SReclaimable, cached is just Cached.
        assert_eq!(memory.cached, 150 * 1024);
    }

    #[test]
    fn temp_millidegrees_convert_to_celsius() {
        assert_eq!(parse_temp_millidegrees("65000\n"), Some(65.0));
        assert_eq!(parse_temp_millidegrees(" 25000 "), Some(25.0));
        assert_eq!(parse_temp_millidegrees("-5000"), Some(-5.0));
        assert_eq!(parse_temp_millidegrees("nonsense"), None);
        assert_eq!(parse_temp_millidegrees(""), None);
    }

    #[test]
    fn hwmon_prefers_known_cpu_chips() {
        let entries = vec![
            ("acpitz".to_string(), Some("25000".to_string())),
            ("coretemp".to_string(), Some("65000".to_string())),
            ("k10temp".to_string(), Some("40000".to_string())),
        ];
        assert_eq!(pick_hwmon_temp(&entries), Some(65.0));

        // Unrelated chips are ignored.
        let entries = vec![("acpitz".to_string(), Some("25000".to_string()))];
        assert_eq!(pick_hwmon_temp(&entries), None);

        // A known chip with an unreadable reading does not win.
        let entries = vec![
            ("coretemp".to_string(), None),
            ("zenpower".to_string(), Some("50000".to_string())),
        ];
        assert_eq!(pick_hwmon_temp(&entries), Some(50.0));
    }

    #[test]
    fn thermal_prefers_cpu_zones_then_plausible_ones() {
        let entries = vec![
            ("acpitz".to_string(), Some("25000".to_string())),
            ("x86_pkg_temp".to_string(), Some("65000".to_string())),
        ];
        assert_eq!(pick_thermal_temp(&entries), Some(65.0));

        // A zone whose type mentions "cpu" also counts as a CPU zone.
        let entries = vec![
            ("acpitz".to_string(), Some("25000".to_string())),
            ("cpu-thermal".to_string(), Some("55000".to_string())),
        ];
        assert_eq!(pick_thermal_temp(&entries), Some(55.0));

        // Without a CPU zone, the first plausible zone wins.
        let entries = vec![
            ("acpitz".to_string(), Some("25000".to_string())),
            ("other".to_string(), Some("40000".to_string())),
        ];
        assert_eq!(pick_thermal_temp(&entries), Some(25.0));

        // Implausible readings are skipped by the fallback.
        let entries = vec![
            ("bogus".to_string(), Some("999000".to_string())),
            ("ok".to_string(), Some("30000".to_string())),
        ];
        assert_eq!(pick_thermal_temp(&entries), Some(30.0));

        let entries = vec![("bogus".to_string(), Some("999000".to_string()))];
        assert_eq!(pick_thermal_temp(&entries), None);
    }

    #[test]
    fn process_stat_handles_parens_and_spaces_in_comm() {
        let line = "4242 (my (weird) proc) S 1 4242 4242 0 -1 4194560 100 0 0 0 12 34";
        let stat = parse_process_stat(line).unwrap();
        assert_eq!(stat.pid, 4242);
        assert_eq!(stat.comm, "my (weird) proc");
        assert_eq!(stat.state, 'S');
        assert_eq!(stat.jiffies, 46);
    }

    #[test]
    fn process_stat_rejects_truncated_lines() {
        assert!(parse_process_stat("1234 (short) R 1").is_none());
        assert!(parse_process_stat("not a stat line").is_none());
    }

    #[test]
    fn loadavg_takes_three_floats() {
        assert_eq!(
            parse_loadavg("0.52 0.58 0.59 1/1234 5678"),
            [0.52, 0.58, 0.59]
        );
        assert_eq!(parse_loadavg(""), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn uptime_takes_the_first_field() {
        assert_eq!(parse_uptime("12345.67 98765.43"), 12345);
        assert_eq!(parse_uptime("nonsense"), 0);
    }

    #[test]
    fn statm_resident_is_the_second_field() {
        assert_eq!(parse_statm_resident("1234 56 78 9 0 10 0"), 56);
        assert_eq!(parse_statm_resident(""), 0);
    }
}
