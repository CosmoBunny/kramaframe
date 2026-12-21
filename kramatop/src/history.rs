//! Ring buffers of recent samples feeding the graph panels.
//!
//! Data is pushed once per metrics sample, never per frame, so rendering a
//! graph only reads.

use crate::metrics::SystemSnapshot;

/// Samples retained per series (about four minutes at 500 ms).
pub const CAPACITY: usize = 512;

/// A fixed-capacity ring of `f32` samples.
pub struct Series {
    data: Vec<f32>,
    head: usize,
    len: usize,
}

impl Series {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: vec![0.0; capacity],
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, value: f32) {
        if self.data.is_empty() {
            return;
        }
        self.data[self.head] = value;
        self.head = (self.head + 1) % self.data.len();
        self.len = (self.len + 1).min(self.data.len());
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Value at `index`, `0` being the oldest retained sample.
    pub fn get(&self, index: usize) -> Option<f32> {
        if index >= self.len {
            return None;
        }
        let start = (self.head + self.data.len() - self.len) % self.data.len();
        Some(self.data[(start + index) % self.data.len()])
    }

    /// Largest retained value, or `0.0` when empty.
    pub fn max(&self) -> f32 {
        (0..self.len)
            .filter_map(|i| self.get(i))
            .fold(0.0_f32, f32::max)
    }

    /// Value at `fraction` (`0..=1`) through the retained window, for graphs
    /// that draw fewer columns than there are samples.
    pub fn at_fraction(&self, fraction: f32) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let index = ((fraction.clamp(0.0, 1.0) * (self.len - 1) as f32).round()) as usize;
        self.get(index).unwrap_or(0.0)
    }
}

impl Default for Series {
    fn default() -> Self {
        Self::with_capacity(CAPACITY)
    }
}

/// Every series the graphs draw.
pub struct History {
    pub cpu: Series,
    /// CPU package temperature, normalised to `0..=1` over `0..=100 C`.
    pub cpu_temp: Series,
    /// One line per core, grown to the widest core count seen.
    pub cores: Vec<Series>,
    pub ram: Series,
    /// Page cache share of RAM.
    pub ram_cached: Series,
    pub swap: Series,
    pub net_rx: Series,
    pub net_tx: Series,
    pub gpu: Series,
    /// Incremented on every push, so the renderer can tell when the graphs
    /// have new data even if the quantized snapshot values did not change.
    generation: u64,
}

impl History {
    pub fn new() -> Self {
        Self {
            cpu: Series::default(),
            cpu_temp: Series::default(),
            cores: Vec::new(),
            ram: Series::default(),
            ram_cached: Series::default(),
            swap: Series::default(),
            net_rx: Series::default(),
            net_tx: Series::default(),
            gpu: Series::default(),
            generation: 0,
        }
    }

    /// Records one sample into every series.
    pub fn push(&mut self, snapshot: &SystemSnapshot) {
        self.cpu.push(snapshot.cpu.total);
        self.cpu_temp.push(
            snapshot
                .cpu
                .temp_c
                .map(|t| (t / 100.0).clamp(0.0, 1.0))
                .unwrap_or(0.0),
        );

        while self.cores.len() < snapshot.cpu.cores.len() {
            self.cores.push(Series::default());
        }
        for (line, &value) in self.cores.iter_mut().zip(&snapshot.cpu.cores) {
            line.push(value);
        }

        let memory = snapshot.memory;
        self.ram.push(ratio(memory.used, memory.total));
        self.ram_cached.push(ratio(memory.cached, memory.total));
        self.swap.push(ratio(memory.swap_used, memory.swap_total));
        self.net_rx.push(snapshot.net.rx_rate);
        self.net_tx.push(snapshot.net.tx_rate);
        self.gpu.push(snapshot.gpu.usage.unwrap_or(0.0));
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

fn ratio(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used as f32 / total as f32).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_keeps_the_newest_samples() {
        let mut series = Series::with_capacity(3);
        for value in [1.0, 2.0, 3.0, 4.0] {
            series.push(value);
        }
        assert_eq!(series.len(), 3);
        assert_eq!(series.get(0), Some(2.0));
        assert_eq!(series.get(1), Some(3.0));
        assert_eq!(series.get(2), Some(4.0));
        assert_eq!(series.get(3), None);
    }

    #[test]
    fn series_max_and_fraction() {
        let mut series = Series::with_capacity(4);
        assert_eq!(series.max(), 0.0);
        for value in [0.5, 0.1, 0.9] {
            series.push(value);
        }
        assert_eq!(series.max(), 0.9);
        assert_eq!(series.at_fraction(0.0), 0.5);
        assert_eq!(series.at_fraction(1.0), 0.9);
    }

    #[test]
    fn history_records_a_snapshot() {
        let snapshot = SystemSnapshot {
            cpu: crate::metrics::CpuSnapshot {
                total: 0.5,
                cores: vec![0.2, 0.8],
                frequency_mhz: 0,
                temp_c: None,
            },
            memory: crate::metrics::MemorySnapshot {
                total: 100,
                used: 25,
                swap_total: 10,
                swap_used: 5,
                cached: 0,
            },
            ..SystemSnapshot::default()
        };
        let mut history = History::new();
        history.push(&snapshot);
        assert_eq!(history.cpu.get(0), Some(0.5));
        assert_eq!(history.cores.len(), 2);
        assert_eq!(history.cores[1].get(0), Some(0.8));
        assert_eq!(history.ram.get(0), Some(0.25));
        assert_eq!(history.swap.get(0), Some(0.5));
    }
}
