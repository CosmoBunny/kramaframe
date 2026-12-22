//! Ring buffers of recent samples feeding the graph panels.
//!
//! Data is pushed once per metrics sample, never per frame, so rendering a
//! graph only reads.

use std::cell::{Cell, RefCell};

use ratatui::buffer::Buffer;

use crate::metrics::SystemSnapshot;

/// Rendered graph buffers kept for reuse between frames.
const PLOT_CACHE_SLOTS: usize = 4;

/// Samples retained per series (about four minutes at 500 ms).
pub const CAPACITY: usize = 512;

/// A fixed-capacity ring of `f32` samples.
pub struct Series {
    data: Vec<f32>,
    /// Sample time in milliseconds, parallel to `data`.
    times: Vec<u64>,
    head: usize,
    len: usize,
    /// Time of the newest sample, used by the timestamp-free [`push`].
    last_time: u64,
}

impl Series {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: vec![0.0; capacity],
            times: vec![0; capacity],
            head: 0,
            len: 0,
            last_time: 0,
        }
    }

    /// Pushes a sample one second after the previous one. Tests and callers
    /// without a clock use this; the app pushes real timestamps.
    #[cfg(test)]
    pub fn push(&mut self, value: f32) {
        let time = self.last_time.saturating_add(1000);
        self.push_at(value, time);
    }

    /// Pushes a sample taken at `time_ms`.
    pub fn push_at(&mut self, value: f32, time_ms: u64) {
        if self.data.is_empty() {
            return;
        }
        self.data[self.head] = value;
        self.times[self.head] = time_ms;
        self.last_time = time_ms;
        self.head = (self.head + 1) % self.data.len();
        self.len = (self.len + 1).min(self.data.len());
    }

    /// Time of the sample at `index`, `0` being the oldest retained.
    pub fn time_at(&self, index: usize) -> Option<u64> {
        if index >= self.len {
            return None;
        }
        let start = (self.head + self.data.len() - self.len) % self.data.len();
        Some(self.times[(start + index) % self.data.len()])
    }

    /// Folds the retained samples into `out` by time: column `i` is the
    /// sample held at that instant, so the result is a continuous strip
    /// instead of isolated spikes. Samples older than the window expire.
    pub fn columns(&self, width: usize, now_ms: u64, window_ms: u64, out: &mut [f32]) {
        out.fill(0.0);
        if width == 0 || window_ms == 0 || self.len == 0 {
            return;
        }
        let out = &mut out[..width];
        // Signed start: before the window has filled, the newest sample sits
        // at the right edge and the graph grows leftwards from it.
        let start = now_ms as i64 - window_ms as i64;
        let mut next = 0;
        let mut held: Option<(i64, f32)> = None;

        for (column, slot) in out.iter_mut().enumerate() {
            // Right edge of the column (inclusive); the last column ends at
            // `now`, so a brand-new sample is visible immediately.
            let time = if column + 1 == width {
                now_ms as i64
            } else {
                start + ((column as u64 + 1) * window_ms / width as u64) as i64 - 1
            };
            while next < self.len {
                let Some(sample_time) = self.time_at(next) else {
                    break;
                };
                if sample_time as i64 > time {
                    break;
                }
                held = Some((sample_time as i64, self.get(next).unwrap_or(0.0)));
                next += 1;
            }
            // A held value older than the whole window has scrolled out.
            if held.is_some_and(|(held_time, _)| held_time + (window_ms as i64) < now_ms as i64) {
                held = None;
            }
            if let Some((_, value)) = held {
                *slot = value;
            }
        }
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

    /// Smallest retained value, or `0.0` when empty.
    pub fn min(&self) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        (0..self.len)
            .filter_map(|i| self.get(i))
            .fold(f32::INFINITY, f32::min)
    }

    /// Value at `fraction` (`0..=1`) through the retained window, for graphs
    /// that draw fewer columns than there are samples.
    #[cfg(test)]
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

/// Lowest network scale, so an idle link does not turn noise into mountains.
pub const NET_FLOOR: f32 = 1024.0;

/// Bytes in one gibibyte, for the cached-memory axis.
const GIB: f32 = 1024.0 * 1024.0 * 1024.0;

/// Smallest span of a percentage axis.
const MIN_PERCENT_SPAN: f32 = 10.0;

/// A display range for one graph axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Range {
    pub min: f32,
    pub max: f32,
}

impl Range {
    /// A sane fallback before any sample was recorded.
    pub const ZERO: Self = Self { min: 0.0, max: 1.0 };

    /// A range anchored at zero, for usage axes.
    pub fn from_zero(peak: f32, min_span: f32) -> Self {
        let peak = finite_nonneg(peak);
        let min_span = if min_span.is_finite() && min_span > 0.0 {
            min_span
        } else {
            1.0
        };
        let target = (peak * 1.05).max(min_span);
        Self {
            min: 0.0,
            max: nice_ceil(target),
        }
    }

    /// A range around observed values, padded on both ends.
    pub fn around(min: f32, max: f32, min_span: f32) -> Self {
        let (mut lo, mut hi) = (finite(min), finite(max));
        if hi < lo {
            core::mem::swap(&mut lo, &mut hi);
        }
        let min_span = if min_span.is_finite() && min_span > 0.0 {
            min_span
        } else {
            1.0
        };
        if hi - lo < min_span {
            let center = (lo + hi) / 2.0;
            lo = center - min_span / 2.0;
            hi = center + min_span / 2.0;
        }
        let pad = (hi - lo) * 0.05;
        lo -= pad;
        hi += pad;
        let step = nice_step((hi - lo).max(f32::MIN_POSITIVE));
        let min = (lo / step).floor() * step;
        let max = (hi / step).ceil() * step;
        if max > min {
            Self { min, max }
        } else {
            Self {
                min,
                max: min + step,
            }
        }
    }

    /// Keeps both ends inside `lo..=hi`.
    pub fn clamp(self, lo: f32, hi: f32) -> Self {
        let min = self.min.clamp(lo, hi);
        let max = self.max.clamp(lo, hi);
        if max > min {
            Self { min, max }
        } else {
            Self {
                min,
                max: (min + 1.0).min(hi).max(min),
            }
        }
    }
}

fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn finite_nonneg(value: f32) -> f32 {
    finite(value).max(0.0)
}

/// A "nice" step near `span / 5`, from the `1, 2, 2.5, 5, 10` family.
fn nice_step(span: f32) -> f32 {
    if span <= 0.0 || !span.is_finite() {
        return 1.0;
    }
    let rough = span / 5.0;
    let base = 10f32.powf(rough.log10().floor());
    let norm = rough / base;
    let mult = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 2.5 {
        2.5
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    let step = mult * base;
    if step > 0.0 && step.is_finite() {
        step
    } else {
        1.0
    }
}

/// Rounds `value` up to a multiple of its nice step.
fn nice_ceil(value: f32) -> f32 {
    if value <= 0.0 || !value.is_finite() {
        return 0.0;
    }
    let step = nice_step(value);
    (value / step).ceil() * step
}

fn percent_range(series: &Series) -> Range {
    Range::from_zero(series.max() * 100.0, MIN_PERCENT_SPAN).clamp(0.0, 100.0)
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
    /// Total memory, needed to turn the cached ratio into a gibibyte range.
    ram_total: u64,
    // Axis ranges are recomputed once per push, never per frame.
    range_cpu: Range,
    range_temp: Range,
    range_ram: Range,
    range_cached: Range,
    range_net: Range,
    range_gpu: Range,
    /// Incremented on every push, so the renderer can tell when the graphs
    /// have new data even if the quantized snapshot values did not change.
    generation: u64,
    /// Time of the newest sample, in milliseconds.
    clock: u64,
    /// Ring of rendered plot buffers. A graph is a pure function of its
    /// history, geometry, style and theme, so animation frames reuse the
    /// last render instead of repeating it.
    plot_cache: RefCell<Vec<Option<(u64, Buffer)>>>,
    plot_cache_next: Cell<usize>,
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
            ram_total: 0,
            range_cpu: Range::ZERO,
            range_temp: Range::ZERO,
            range_ram: Range::ZERO,
            range_cached: Range::ZERO,
            range_net: Range::ZERO,
            range_gpu: Range::ZERO,
            clock: 0,
            generation: 0,
            plot_cache: RefCell::new(vec![None; PLOT_CACHE_SLOTS]),
            plot_cache_next: Cell::new(0),
        }
    }

    /// Records one sample, one second after the previous one.
    #[cfg(test)]
    pub fn push(&mut self, snapshot: &SystemSnapshot) {
        let now = self.clock.saturating_add(1000);
        self.push_at(snapshot, now);
    }

    /// Records one sample taken at `now_ms` into every series.
    pub fn push_at(&mut self, snapshot: &SystemSnapshot, now_ms: u64) {
        self.clock = now_ms;
        self.cpu.push_at(snapshot.cpu.total, now_ms);
        self.cpu_temp.push_at(
            snapshot
                .cpu
                .temp_c
                .map(|t| (t / 100.0).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            now_ms,
        );

        while self.cores.len() < snapshot.cpu.cores.len() {
            self.cores.push(Series::default());
        }
        for (line, &value) in self.cores.iter_mut().zip(&snapshot.cpu.cores) {
            line.push_at(value, now_ms);
        }

        let memory = snapshot.memory;
        self.ram_total = memory.total;
        self.ram.push_at(ratio(memory.used, memory.total), now_ms);
        self.ram_cached
            .push_at(ratio(memory.cached, memory.total), now_ms);
        self.swap
            .push_at(ratio(memory.swap_used, memory.swap_total), now_ms);
        self.net_rx.push_at(snapshot.net.rx_rate, now_ms);
        self.net_tx.push_at(snapshot.net.tx_rate, now_ms);
        self.gpu.push_at(snapshot.gpu.usage.unwrap_or(0.0), now_ms);
        self.recompute_ranges();
        self.generation = self.generation.wrapping_add(1);
    }

    /// Recomputes every cached axis range from the current series contents.
    ///
    /// Called from [`push`](Self::push) only, so rendering never scans the
    /// ring buffers to find an axis bound.
    fn recompute_ranges(&mut self) {
        self.range_cpu = percent_range(&self.cpu);
        self.range_ram = percent_range(&self.ram);
        self.range_gpu = percent_range(&self.gpu);

        let temp = Range::around(
            self.cpu_temp.min() * 100.0,
            self.cpu_temp.max() * 100.0,
            5.0,
        )
        .clamp(0.0, 100.0);
        self.range_temp = temp;

        let total_gib = self.ram_total as f32 / GIB;
        let cached_min = self.ram_cached.min() * total_gib;
        let cached_max = self.ram_cached.max() * total_gib;
        let cached_span = (cached_max * 0.1).max(0.5);
        self.range_cached = Range::around(cached_min, cached_max, cached_span).clamp(0.0, f32::MAX);

        self.range_net = Range {
            min: 0.0,
            max: self.net_rx.max().max(self.net_tx.max()).max(NET_FLOOR),
        };
    }

    pub fn cpu_range(&self) -> Range {
        self.range_cpu
    }

    /// Package temperature range in degrees Celsius.
    pub fn temp_range(&self) -> Range {
        self.range_temp
    }

    pub fn ram_range(&self) -> Range {
        self.range_ram
    }

    /// Page-cache range in gibibytes.
    pub fn cached_range(&self) -> Range {
        self.range_cached
    }

    /// Network range in bytes per second.
    pub fn net_range(&self) -> Range {
        self.range_net
    }

    pub fn gpu_range(&self) -> Range {
        self.range_gpu
    }

    /// Total memory in bytes, for converting cached fractions to gibibytes.
    pub fn ram_total(&self) -> u64 {
        self.ram_total
    }

    /// Reads a cached plot for `key`, if the ring still holds it.
    pub fn cached_plot<R>(&self, key: u64, read: impl FnOnce(Option<&Buffer>) -> R) -> R {
        let cache = self.plot_cache.borrow();
        read(
            cache
                .iter()
                .flatten()
                .find(|(cached, _)| *cached == key)
                .map(|(_, buffer)| buffer),
        )
    }

    /// Stores a rendered plot in the next ring slot, evicting the oldest.
    pub fn store_plot(&self, key: u64, buffer: Buffer) {
        let mut cache = self.plot_cache.borrow_mut();
        if cache.is_empty() {
            return;
        }
        let slot = self.plot_cache_next.get() % cache.len();
        self.plot_cache_next.set(slot + 1);
        cache[slot] = Some((key, buffer));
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
    fn columns_follow_time_not_sample_count() {
        let mut series = Series::with_capacity(8);
        series.push_at(1.0, 0);
        series.push_at(2.0, 1000);
        series.push_at(9.0, 1500);
        series.push_at(3.0, 2000);

        let mut out = [0.0; 4];
        // Window 0..=4000, ending now: each column holds the sample at that
        // instant, so the plot is a continuous strip.
        series.columns(4, 4000, 4000, &mut out);
        assert_eq!(out, [1.0, 9.0, 3.0, 3.0]);

        // Time moved on: old samples expire instead of stretching.
        series.columns(4, 20_000, 4000, &mut out);
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn a_single_sample_grows_from_the_right() {
        let mut series = Series::with_capacity(4);
        series.push_at(0.5, 0);
        let mut out = [0.0; 8];
        series.columns(8, 0, 60_000, &mut out);
        assert_eq!(out[7], 0.5, "the newest sample starts at the right edge");
        assert_eq!(
            out[..7],
            [0.0; 7],
            "nothing is painted into the future-past"
        );
        // Once the window has passed it, the strip fills the width.
        series.columns(8, 60_000, 60_000, &mut out);
        assert_eq!(out, [0.5; 8]);
        // And then scrolls out completely.
        series.columns(8, 60_001, 60_000, &mut out);
        assert_eq!(out, [0.0; 8]);
    }

    #[test]
    fn plot_cache_is_a_keyed_ring() {
        let history = History::new();
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 2, 1));
        buffer[(0, 0)].set_symbol("x");
        history.store_plot(7, buffer);

        history.cached_plot(7, |cached| {
            assert_eq!(cached.expect("cached")[(0, 0)].symbol(), "x");
        });
        history.cached_plot(8, |cached| assert!(cached.is_none()));

        // Filling the ring evicts older entries instead of growing forever.
        for key in 9..=(8 + PLOT_CACHE_SLOTS as u64) {
            history.store_plot(key, Buffer::empty(ratatui::layout::Rect::new(0, 0, 1, 1)));
        }
        history.cached_plot(7, |cached| assert!(cached.is_none()));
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

    #[test]
    fn series_min_and_max() {
        let mut series = Series::with_capacity(4);
        assert_eq!(series.min(), 0.0);
        assert_eq!(series.max(), 0.0);
        for value in [0.5, 0.1, 0.9] {
            series.push(value);
        }
        assert_eq!(series.min(), 0.1);
        assert_eq!(series.max(), 0.9);
    }

    #[test]
    fn zero_anchored_range_pads_and_rounds() {
        let range = Range::from_zero(50.0, 10.0);
        assert_eq!(range.min, 0.0);
        // 5% padding plus nice rounding leaves headroom above the peak.
        assert!(range.max > 50.0);
        assert!(range.max >= 52.5);
    }

    #[test]
    fn nice_rounding_uses_decimal_steps() {
        assert_eq!(nice_step(50.0), 10.0);
        assert_eq!(nice_ceil(52.5), 60.0);
        assert_eq!(nice_step(5.0), 1.0);
        assert_eq!(nice_ceil(5.0), 5.0);
        // Degenerate spans still produce a usable positive step.
        assert!(nice_step(0.0) > 0.0);
        assert!(nice_step(f32::NAN) > 0.0);
    }

    #[test]
    fn range_around_keeps_a_minimum_span() {
        let flat = Range::around(20.0, 20.0, 5.0);
        assert!(flat.max - flat.min >= 5.0);
        assert!(flat.min <= 20.0 && flat.max >= 20.0);

        let observed = Range::around(35.0, 57.0, 5.0);
        assert!(observed.min <= 35.0);
        assert!(observed.max >= 57.0);
    }

    #[test]
    fn percent_ranges_clamp_to_a_hundred() {
        let range = Range::from_zero(100.0, 10.0).clamp(0.0, 100.0);
        assert_eq!(range.min, 0.0);
        assert_eq!(range.max, 100.0);
        assert!(range.max <= 100.0);
    }

    #[test]
    fn history_ranges_are_cached_on_push() {
        let gib = 1024_u64 * 1024 * 1024;
        let snapshot = SystemSnapshot {
            cpu: crate::metrics::CpuSnapshot {
                total: 0.5,
                cores: vec![0.5],
                frequency_mhz: 0,
                temp_c: Some(50.0),
            },
            memory: crate::metrics::MemorySnapshot {
                total: 16 * gib,
                used: 8 * gib,
                cached: 4 * gib,
                swap_total: 2 * gib,
                swap_used: gib,
            },
            net: crate::metrics::NetworkSnapshot {
                rx_rate: 2048.0,
                tx_rate: 512.0,
                ..crate::metrics::NetworkSnapshot::default()
            },
            gpu: crate::metrics::GpuSnapshot {
                usage: Some(0.4),
                ..crate::metrics::GpuSnapshot::default()
            },
            ..SystemSnapshot::default()
        };
        let mut history = History::new();
        history.push(&snapshot);

        assert_eq!(history.cpu_range().min, 0.0);
        assert!(history.cpu_range().max >= 50.0);
        assert!(history.cpu_range().max <= 100.0);
        assert!(history.temp_range().min <= 50.0);
        assert!(history.temp_range().max >= 50.0);
        assert!(history.ram_range().max >= 50.0);
        // 4 GiB cached out of 16 GiB lands inside the cached axis.
        let cached = history.cached_range();
        assert!(cached.min <= 4.0 && cached.max >= 4.0);
        assert!(history.net_range().max >= 2048.0);
        assert!(history.gpu_range().max >= 40.0);
    }
}
