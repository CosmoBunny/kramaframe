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

    /// Pushes a sample. The time argument is accepted so callers can keep
    /// stamping samples without the series retaining a clock.
    #[cfg(test)]
    pub fn push(&mut self, value: f32) {
        self.push_at(value, 0);
    }

    /// Pushes a sample taken at `_time_ms`.
    pub fn push_at(&mut self, value: f32, _time_ms: u64) {
        if self.data.is_empty() {
            return;
        }
        self.data[self.head] = value;
        self.head = (self.head + 1) % self.data.len();
        self.len = (self.len + 1).min(self.data.len());
    }

    /// Copies the newest `width` samples into `out`, newest at the right
    /// edge. Older samples shift left as new ones arrive, so a graph built
    /// from this scrolls like btop instead of being resampled every frame.
    pub fn strip(&self, width: usize, out: &mut [f32]) {
        let width = width.min(out.len());
        out[..width].fill(0.0);
        if width == 0 || self.len == 0 {
            return;
        }
        let take = self.len.min(width);
        let skipped = self.len - take;
        for slot in 0..take {
            out[width - take + slot] = self.get(skipped + slot).unwrap_or(0.0);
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

/// One monitored process: CPU usage (`0..=1`) and resident memory in bytes.
#[derive(Default)]
pub struct ProcessTrack {
    pub pid: u32,
    pub cpu: Series,
    pub ram: Series,
    range_cpu: Range,
    range_ram: Range,
}

impl ProcessTrack {
    /// CPU usage range in percent.
    pub fn cpu_range(&self) -> Range {
        self.range_cpu
    }

    /// Resident memory range in bytes.
    pub fn ram_range(&self) -> Range {
        self.range_ram
    }
}

/// One network interface's upload and download throughput history.
#[derive(Default)]
pub struct NetTrack {
    pub name: String,
    pub tx: Series,
    pub rx: Series,
}

/// Every series the graphs draw.
pub struct History {
    pub cpu: Series,
    /// CPU package temperature, normalised to `0..=1` over `0..=100 C`.
    pub cpu_temp: Series,
    /// CPU frequency in MHz, for the frequency view.
    pub cpu_freq: Series,
    /// One line per core, grown to the widest core count seen.
    pub cores: Vec<Series>,
    pub ram: Series,
    /// Page cache share of RAM.
    pub ram_cached: Series,
    pub swap: Series,
    pub net_rx: Series,
    pub net_tx: Series,
    pub gpu: Series,
    /// Aggregate disk read/write throughput in bytes per second.
    pub disk_read: Series,
    pub disk_write: Series,
    /// Used fraction of the mount selected in the disk panel.
    pub disk_used: Series,
    /// Per-process CPU and resident-memory histories for the monitor cards.
    pub process_tracks: Vec<ProcessTrack>,
    /// Per-interface upload/download histories for the NET rows.
    pub net_tracks: Vec<NetTrack>,
    // Axis ranges are recomputed once per push, never per frame.
    range_cpu: Range,
    range_temp: Range,
    range_freq: Range,
    range_net: Range,
    range_gpu: Range,
    range_disk_io: Range,
    range_disk_used: Range,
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
            cpu_freq: Series::default(),
            cores: Vec::new(),
            ram: Series::default(),
            ram_cached: Series::default(),
            swap: Series::default(),
            net_rx: Series::default(),
            net_tx: Series::default(),
            gpu: Series::default(),
            disk_read: Series::default(),
            disk_write: Series::default(),
            disk_used: Series::default(),
            process_tracks: Vec::new(),
            net_tracks: Vec::new(),
            range_cpu: Range::ZERO,
            range_temp: Range::ZERO,
            range_freq: Range::ZERO,
            range_net: Range::ZERO,
            range_gpu: Range::ZERO,
            range_disk_io: Range::ZERO,
            range_disk_used: Range::ZERO,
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
        self.cpu_freq
            .push_at(snapshot.cpu.frequency_mhz as f32, now_ms);

        while self.cores.len() < snapshot.cpu.cores.len() {
            self.cores.push(Series::default());
        }
        for (line, &value) in self.cores.iter_mut().zip(&snapshot.cpu.cores) {
            line.push_at(value, now_ms);
        }

        let memory = snapshot.memory;
        self.ram.push_at(ratio(memory.used, memory.total), now_ms);
        self.ram_cached
            .push_at(ratio(memory.cached, memory.total), now_ms);
        self.swap
            .push_at(ratio(memory.swap_used, memory.swap_total), now_ms);
        self.net_rx.push_at(snapshot.net.rx_rate, now_ms);
        self.net_tx.push_at(snapshot.net.tx_rate, now_ms);
        self.gpu.push_at(snapshot.gpu.usage.unwrap_or(0.0), now_ms);
        self.disk_read.push_at(snapshot.disk.read_rate, now_ms);
        self.disk_write.push_at(snapshot.disk.write_rate, now_ms);
        self.recompute_ranges();
        self.generation = self.generation.wrapping_add(1);
    }

    /// Recomputes every cached axis range from the current series contents.
    ///
    /// Called from [`push`](Self::push) only, so rendering never scans the
    /// ring buffers to find an axis bound.
    fn recompute_ranges(&mut self) {
        self.range_cpu = percent_range(&self.cpu);
        self.range_gpu = percent_range(&self.gpu);

        let temp = Range::around(
            self.cpu_temp.min() * 100.0,
            self.cpu_temp.max() * 100.0,
            5.0,
        )
        .clamp(0.0, 100.0);
        self.range_temp = temp;

        self.range_freq =
            Range::around(self.cpu_freq.min(), self.cpu_freq.max(), 100.0).clamp(0.0, 100_000.0);

        self.range_net = Range {
            min: 0.0,
            max: self.net_rx.max().max(self.net_tx.max()).max(NET_FLOOR),
        };

        self.range_disk_io = Range {
            min: 0.0,
            max: self.disk_read.max().max(self.disk_write.max()).max(1.0),
        };
        self.range_disk_used = percent_range(&self.disk_used);
    }

    /// Pushes the used fraction of the selected mount onto its own series.
    /// Called by the app right after [`push_at`](Self::push_at).
    pub fn push_disk_usage(&mut self, value: f32, now_ms: u64) {
        self.disk_used.push_at(value.clamp(0.0, 1.0), now_ms);
        self.range_disk_used = percent_range(&self.disk_used);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Drops the usage history when the selected mount changes.
    pub fn reset_disk_usage(&mut self) {
        self.disk_used = Series::default();
        self.range_disk_used = Range::ZERO;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Keeps exactly the tracks for `pids`, in that order, preserving the
    /// history of PIDs that stay selected and starting the rest fresh.
    pub fn sync_process_tracks(&mut self, pids: &[u32]) -> bool {
        let before: Vec<u32> = self.process_tracks.iter().map(|track| track.pid).collect();
        let mut old = std::mem::take(&mut self.process_tracks);
        let mut next = Vec::with_capacity(pids.len());
        for pid in pids {
            if let Some(position) = old.iter().position(|track| track.pid == *pid) {
                next.push(old.swap_remove(position));
            } else {
                next.push(ProcessTrack {
                    pid: *pid,
                    ..ProcessTrack::default()
                });
            }
        }
        let after: Vec<u32> = next.iter().map(|track| track.pid).collect();
        self.process_tracks = next;
        let changed = before != after;
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }

    /// Records one sample for every tracked process.
    pub fn push_process_samples(&mut self, samples: &[(u32, f32, u64)], now_ms: u64) {
        for (pid, cpu, ram) in samples {
            if let Some(track) = self.process_tracks.iter_mut().find(|t| t.pid == *pid) {
                track.cpu.push_at(cpu.clamp(0.0, 1.0), now_ms);
                track.ram.push_at(*ram as f32, now_ms);
                track.range_cpu = percent_range(&track.cpu);
                track.range_ram = Range::from_zero(track.ram.max(), 1024.0);
            }
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Forgets every monitored process.
    pub fn reset_process_tracks(&mut self) {
        self.process_tracks.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    /// Track for one monitored PID.
    pub fn process_track(&self, pid: u32) -> Option<&ProcessTrack> {
        self.process_tracks.iter().find(|track| track.pid == pid)
    }

    /// Keeps exactly the tracks for `names`, preserving the history of
    /// interfaces that stay present and starting new ones fresh.
    pub fn sync_net_tracks(&mut self, names: &[String]) -> bool {
        let before: Vec<String> = self.net_tracks.iter().map(|t| t.name.clone()).collect();
        let mut old = std::mem::take(&mut self.net_tracks);
        let mut next = Vec::with_capacity(names.len());
        for name in names {
            if let Some(position) = old.iter().position(|t| t.name == *name) {
                next.push(old.swap_remove(position));
            } else {
                next.push(NetTrack {
                    name: name.clone(),
                    ..NetTrack::default()
                });
            }
        }
        self.net_tracks = next;
        let after: Vec<String> = self.net_tracks.iter().map(|t| t.name.clone()).collect();
        let changed = before != after;
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
        changed
    }

    /// Records one `(tx, rx)` byte-rate sample per interface.
    pub fn push_net_samples(&mut self, samples: &[(String, f32, f32)], now_ms: u64) {
        for (name, tx, rx) in samples {
            if let Some(track) = self.net_tracks.iter_mut().find(|t| t.name == *name) {
                track.tx.push_at(*tx, now_ms);
                track.rx.push_at(*rx, now_ms);
            }
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Track for one interface.
    pub fn net_track(&self, name: &str) -> Option<&NetTrack> {
        self.net_tracks.iter().find(|track| track.name == name)
    }

    pub fn cpu_range(&self) -> Range {
        self.range_cpu
    }

    /// Package temperature range in degrees Celsius.
    pub fn temp_range(&self) -> Range {
        self.range_temp
    }

    /// CPU frequency range in MHz.
    pub fn freq_range(&self) -> Range {
        self.range_freq
    }

    /// Network range in bytes per second.
    pub fn net_range(&self) -> Range {
        self.range_net
    }

    pub fn gpu_range(&self) -> Range {
        self.range_gpu
    }

    /// Disk I/O range in bytes per second.
    pub fn disk_io_range(&self) -> Range {
        self.range_disk_io
    }

    /// Disk usage range in percent.
    pub fn disk_used_range(&self) -> Range {
        self.range_disk_used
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
    fn process_tracks_follow_the_selection() {
        let mut history = History::new();
        history.sync_process_tracks(&[1, 2]);
        history.push_process_samples(&[(1, 0.2, 100), (2, 0.5, 300)], 0);
        history.push_process_samples(&[(1, 0.4, 200), (2, 0.1, 400)], 1000);
        let one = history.process_track(1).expect("track 1");
        assert_eq!(one.cpu.len(), 2);
        assert_eq!(one.ram.len(), 2);
        assert_eq!(one.pid, 1);

        // Reordering keeps each PID's history.
        history.sync_process_tracks(&[2, 1]);
        assert_eq!(history.process_tracks[0].pid, 2);
        assert_eq!(history.process_track(1).unwrap().cpu.len(), 2);

        // A PID that leaves the selection is dropped.
        history.sync_process_tracks(&[2]);
        assert!(history.process_track(1).is_none());
        history.reset_process_tracks();
        assert!(history.process_tracks.is_empty());
    }

    #[test]
    fn net_tracks_follow_the_interfaces() {
        let mut history = History::new();
        let names = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        history.sync_net_tracks(&names(&["lo", "wlp3"]));
        history.push_net_samples(
            &[("lo".into(), 10.0, 20.0), ("wlp3".into(), 100.0, 200.0)],
            0,
        );
        history.push_net_samples(
            &[("lo".into(), 10.0, 20.0), ("wlp3".into(), 300.0, 400.0)],
            1000,
        );
        let wlp = history.net_track("wlp3").expect("wlp3 track");
        assert_eq!(wlp.tx.len(), 2);
        assert_eq!(wlp.rx.len(), 2);
        assert_eq!(wlp.tx.get(1), Some(300.0));

        history.sync_net_tracks(&names(&["wlp3", "lo"]));
        assert_eq!(history.net_tracks[0].name, "wlp3");
        assert_eq!(history.net_track("lo").unwrap().rx.len(), 2);
        history.sync_net_tracks(&names(&["wlp3"]));
        assert!(history.net_track("lo").is_none());
    }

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
    fn strip_pins_the_newest_sample_to_the_right() {
        let mut series = Series::with_capacity(4);
        series.push(1.0);
        series.push(2.0);

        let mut out = [0.0; 5];
        series.strip(5, &mut out);
        assert_eq!(out, [0.0, 0.0, 0.0, 1.0, 2.0]);

        // A full strip scrolls: the newest stays on the right and the oldest
        // falls off the left.
        series.push(3.0);
        series.push(4.0);
        series.push(5.0);
        series.strip(3, &mut out);
        assert_eq!(&out[..3], &[3.0, 4.0, 5.0]);
    }

    #[test]
    fn strip_handles_empty_and_zero_width() {
        let series = Series::with_capacity(4);
        let mut out = [7.0; 3];
        series.strip(3, &mut out);
        assert_eq!(out, [0.0; 3]);
        series.strip(0, &mut out);
        assert_eq!(out, [0.0; 3]);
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
                model: String::new(),
                temp_c: None,
            },
            memory: crate::metrics::MemorySnapshot {
                total: 100,
                used: 25,
                swap_total: 10,
                swap_used: 5,
                cached: 0,
                ..crate::metrics::MemorySnapshot::default()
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
                model: String::new(),
                temp_c: Some(50.0),
            },
            memory: crate::metrics::MemorySnapshot {
                total: 16 * gib,
                used: 8 * gib,
                cached: 4 * gib,
                swap_total: 2 * gib,
                swap_used: gib,
                ..crate::metrics::MemorySnapshot::default()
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
        let last = history.ram.len().saturating_sub(1);
        assert!(history.ram.get(last).unwrap_or(0.0) >= 0.5);
        // 4 GiB cached out of 16 GiB is a quarter of RAM.
        assert!((history.ram_cached.get(last).unwrap_or(0.0) - 0.25).abs() < 0.001);
        assert!(history.net_range().max >= 2048.0);
        assert!(history.gpu_range().max >= 40.0);
    }
}
