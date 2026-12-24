//! System metrics: a backend-agnostic snapshot plus the sampling trait.

pub mod disk;
pub mod gpu;
pub mod net;
pub mod procfs;

/// CPU usage in the `0..=1` range.
#[derive(Clone, Debug, Default)]
pub struct CpuSnapshot {
    pub total: f32,
    pub cores: Vec<f32>,
    pub frequency_mhz: u32,
    /// CPU model name from `/proc/cpuinfo`, when available.
    pub model: String,
    /// Package temperature in degrees Celsius, when readable.
    pub temp_c: Option<f32>,
}

/// Memory type reported by SMBIOS/EDAC when readable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DramType {
    #[default]
    Unknown,
    Ddr2,
    Ddr3,
    Ddr4,
    Ddr5,
    Lpddr3,
    Lpddr4,
    Lpddr5,
}

impl DramType {
    pub fn label(self) -> &'static str {
        match self {
            DramType::Unknown => "Unknown",
            DramType::Ddr2 => "DDR2",
            DramType::Ddr3 => "DDR3",
            DramType::Ddr4 => "DDR4",
            DramType::Ddr5 => "DDR5",
            DramType::Lpddr3 => "LPDDR3",
            DramType::Lpddr4 => "LPDDR4",
            DramType::Lpddr5 => "LPDDR5",
        }
    }

    pub fn parse(text: &str) -> Self {
        let upper = text.to_ascii_uppercase();
        if upper.contains("LPDDR5") {
            DramType::Lpddr5
        } else if upper.contains("LPDDR4") {
            DramType::Lpddr4
        } else if upper.contains("LPDDR3") {
            DramType::Lpddr3
        } else if upper.contains("DDR5") {
            DramType::Ddr5
        } else if upper.contains("DDR4") {
            DramType::Ddr4
        } else if upper.contains("DDR3") {
            DramType::Ddr3
        } else if upper.contains("DDR2") {
            DramType::Ddr2
        } else {
            DramType::Unknown
        }
    }
}

/// Memory usage in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemorySnapshot {
    pub total: u64,
    pub used: u64,
    /// Page cache (Cached + SReclaimable), in bytes.
    pub cached: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// Installed memory type and clock, when firmware exposes them.
    pub dram: DramType,
    pub dram_freq_mhz: u32,
}

/// One network interface with cumulative counters and current rates.
#[derive(Clone, Debug, Default)]
pub struct NetInterface {
    pub name: String,
    pub rx_total: u64,
    pub tx_total: u64,
    /// Bytes per second since the previous sample.
    pub rx_rate: f32,
    pub tx_rate: f32,
}

/// Network throughput, aggregated over non-loopback interfaces.
#[derive(Clone, Debug, Default)]
pub struct NetworkSnapshot {
    pub interfaces: Vec<NetInterface>,
    pub rx_rate: f32,
    pub tx_rate: f32,
}

/// GPU state. Every value is optional because the source differs per vendor.
#[derive(Clone, Debug, Default)]
pub struct GpuSnapshot {
    pub name: String,
    /// Whether a usable source was found.
    pub available: bool,
    /// Busy fraction in `0..=1`.
    pub usage: Option<f32>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    pub temp_c: Option<u32>,
    pub freq_mhz: Option<u32>,
}

/// One process row.
#[derive(Clone, Debug, Default)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub memory: u64,
    pub state: char,
    /// Number of threads in the process.
    pub threads: u32,
    /// Executable path resolved from `/proc/<pid>/exe`, when readable.
    pub exe: String,
    /// Recent activity levels (`0..=7`, oldest first) for the state sparkline.
    pub activity: [u8; 5],
}

/// One storage device with the usage of its mounted filesystems.
#[derive(Clone, Debug, Default)]
pub struct DiskStorage {
    /// Whole-disk name, e.g. `sda` or `nvme0n1`.
    pub name: String,
    /// Whole-disk capacity, or the mounted partition total when unknown.
    pub total: u64,
    pub used: u64,
    pub avail: u64,
    /// Number of mounted filesystems living on this device.
    pub mounts: usize,
}

/// Drive health attributes; every field is optional per drive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskHealth {
    pub device: String,
    pub used_percent: Option<u8>,
    pub media_errors: Option<u64>,
    pub available_spare: Option<u8>,
    pub critical_warning: Option<u8>,
    pub temp_c: Option<u32>,
    pub passed: Option<bool>,
}

/// Disk mounts, I/O throughput and drive health.
#[derive(Clone, Debug, Default)]
pub struct DiskSnapshot {
    pub storages: Vec<DiskStorage>,
    /// Aggregate read bytes per second over whole disks.
    pub read_rate: f32,
    /// Aggregate write bytes per second over whole disks.
    pub write_rate: f32,
    pub health: Vec<DiskHealth>,
}

/// Everything sampled in one refresh.
#[derive(Clone, Debug, Default)]
pub struct SystemSnapshot {
    pub cpu: CpuSnapshot,
    pub memory: MemorySnapshot,
    pub load: [f32; 3],
    pub uptime_secs: u64,
    pub processes: Vec<ProcessInfo>,
    pub net: NetworkSnapshot,
    pub gpu: GpuSnapshot,
    pub disk: DiskSnapshot,
}

/// A source of system metrics.
pub trait Metrics: Send {
    /// Samples the system and returns the current snapshot.
    fn sample(&mut self) -> SystemSnapshot;

    /// Tells the backend whether a GPU panel is visible, so expensive probes
    /// only run while their output is on screen.
    fn set_gpu_active(&mut self, _active: bool) {}

    /// Tells the backend whether the process table is visible, so the
    /// per-process `/proc` scan can be skipped while it is hidden.
    fn set_process_active(&mut self, _active: bool) {}

    /// Tells the backend how many process rows to keep, including the buffer
    /// above the visible window used for scrolling, sorting and search.
    fn set_process_rows(&mut self, _rows: usize) {}

    /// Tells the backend whether the disk panel is visible, so mount sizing,
    /// I/O parsing and health probes only run while their output is on screen.
    fn set_disk_active(&mut self, _active: bool) {}
}

/// Creates the backend for the current platform.
pub fn default_backend() -> Box<dyn Metrics> {
    Box::new(procfs::Procfs::new())
}
