//! Per-section CPU accounting for `--profile`.
//!
//! The event loop records how long each stage took; on exit the totals are
//! normalised per second and classified by their share of the process's CPU
//! time. Counting `Instant` pairs adds a few nanoseconds per frame and is only
//! enabled by the flag.

use std::fmt::Write;
use std::time::Duration;

/// A timed stage of the event loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// `metrics.sample()`: `/proc` scans, process parsing, net and GPU.
    Sample,
    /// kramaframe progress updates.
    Animator,
    /// Rect interpolation and tiling-tree updates.
    Layout,
    /// Bar value interpolation.
    Bars,
    /// Hashing the frame to decide whether to redraw.
    Signature,
    /// Rendering the widgets into the frame buffer.
    Render,
    /// Diffing the buffer and writing it to the terminal (framebuffer I/O).
    Flush,
    /// Reading and dispatching terminal events.
    Input,
    /// Blocking in `poll()`; wall time, not CPU.
    Wait,
}

impl Section {
    /// Sections that consume CPU, in report order.
    pub const CPU: [Section; 8] = [
        Section::Sample,
        Section::Render,
        Section::Flush,
        Section::Signature,
        Section::Animator,
        Section::Layout,
        Section::Bars,
        Section::Input,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Section::Sample => "sample",
            Section::Animator => "animator",
            Section::Layout => "layout",
            Section::Bars => "bars",
            Section::Signature => "signature",
            Section::Render => "render",
            Section::Flush => "flush",
            Section::Input => "input",
            Section::Wait => "wait",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Accumulated time per section.
#[derive(Clone, Copy, Debug, Default)]
pub struct Profile {
    totals: [Duration; 9],
}

impl Profile {
    pub fn record(&mut self, section: Section, elapsed: Duration) {
        self.totals[section.index()] += elapsed;
    }

    pub fn get(&self, section: Section) -> Duration {
        self.totals[section.index()]
    }

    /// Time spent doing work (everything except waiting for input).
    pub fn cpu_total(&self) -> Duration {
        Section::CPU.iter().map(|section| self.get(*section)).sum()
    }

    /// Human-readable table, normalised to a per-second rate.
    pub fn report(&self, context: &str, elapsed: Duration) -> String {
        let seconds = elapsed.as_secs_f64().max(0.001);
        let cpu = self.cpu_total().as_secs_f64();
        let mut out = String::new();
        let _ = writeln!(out, "profile: {context} ({seconds:.1}s)");
        let _ = writeln!(
            out,
            "{:<10} {:>10} {:>9} {:>7}  class",
            "section", "total ms", "ms/s", "% cpu"
        );
        for section in Section::CPU {
            let time = self.get(section).as_secs_f64();
            let share = if cpu > 0.0 { time / cpu * 100.0 } else { 0.0 };
            let class = match share {
                share if share >= 50.0 => "dominant",
                share if share >= 20.0 => "major",
                share if share >= 5.0 => "minor",
                _ => "trace",
            };
            let _ = writeln!(
                out,
                "{:<10} {:>10.2} {:>9.2} {:>6.1}%  {}",
                section.name(),
                time * 1000.0,
                time * 1000.0 / seconds,
                share,
                class
            );
        }
        let _ = writeln!(
            out,
            "{:<10} {:>10.2} {:>9.2} {:>6.2}%  of one core",
            "cpu total",
            cpu * 1000.0,
            cpu * 1000.0 / seconds,
            cpu * 100.0 / seconds
        );
        let wait = self.get(Section::Wait).as_secs_f64();
        if wait > 0.0 {
            let _ = writeln!(
                out,
                "{:<10} {:>10.2} {:>9.2}  (wall, not cpu)",
                "wait",
                wait * 1000.0,
                wait * 1000.0 / seconds
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_totals_cpu_sections() {
        let mut profile = Profile::default();
        profile.record(Section::Sample, Duration::from_millis(60));
        profile.record(Section::Render, Duration::from_millis(20));
        profile.record(Section::Render, Duration::from_millis(10));
        profile.record(Section::Wait, Duration::from_millis(500));
        assert_eq!(profile.get(Section::Render), Duration::from_millis(30));
        // Waiting is excluded from CPU time.
        assert_eq!(profile.cpu_total(), Duration::from_millis(90));
    }

    #[test]
    fn report_is_per_second_and_classified() {
        let mut profile = Profile::default();
        // 1 s of wall time with 100 ms of CPU: 10% of one core.
        profile.record(Section::Sample, Duration::from_millis(60));
        profile.record(Section::Render, Duration::from_millis(20));
        profile.record(Section::Flush, Duration::from_millis(10));
        profile.record(Section::Signature, Duration::from_millis(10));
        profile.record(Section::Wait, Duration::from_millis(900));
        let report = profile.report("100 ms, animated", Duration::from_secs(1));
        assert!(report.contains("sample"));
        assert!(report.contains("dominant"), "{report}");
        assert!(report.contains("major"), "{report}");
        assert!(report.contains("trace"), "{report}");
        assert!(report.contains("10.00%"), "{report}");
        assert!(report.contains("wait"));
        assert!(report.contains("not cpu"));
    }
}
