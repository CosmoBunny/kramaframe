//! System metrics: a backend-agnostic snapshot plus the sampling trait.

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

/// Memory usage in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemorySnapshot {
    pub total: u64,
    pub used: u64,
    /// Page cache (Cached + SReclaimable), in bytes.
    pub cached: u64,
    pub swap_total: u64,
    pub swap_used: u64,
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
    /// Recent activity levels (`0..=7`, oldest first) for the state sparkline.
    pub activity: [u8; 5],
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

    /// Tells the backend how many process rows can actually be displayed, so
    /// it does not sort, format and keep hundreds of invisible entries.
    fn set_process_rows(&mut self, _rows: usize) {}
}

/// Creates the backend for the current platform.
pub fn default_backend() -> Box<dyn Metrics> {
    Box::new(procfs::Procfs::new())
}
