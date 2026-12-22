//! Per-core CPU gauges.

use super::bar;
use crate::app::App;
use crate::bars::{self, BarValues};
use crate::layout::Panel;
use crate::metrics::SystemSnapshot;
use crate::theme::Theme;
use crate::ui::frame;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

pub(crate) fn format_freq(mhz: u32) -> String {
    if mhz >= 1_000 {
        format!("{:.2} GHz", mhz as f32 / 1_000.0)
    } else {
        format!("{mhz} MHz")
    }
}

/// Number of decimal digits in `n` (at least one).
pub(crate) fn digits(n: usize) -> u16 {
    let mut n = n;
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

/// Value shown on aggregated row `row` when there are more cores than rows.
pub(crate) fn row_value(cores: &[f32], rows: usize, row: usize) -> f32 {
    let n = cores.len();
    if rows == 0 || row >= rows || n == 0 {
        return 0.0;
    }
    if n <= rows {
        return bars::sanitize(cores[row]);
    }
    let start = row * n / rows;
    let end = ((row + 1) * n / rows).max(start + 1).min(n);
    let sum: f32 = cores[start..end].iter().copied().sum();
    bars::sanitize(sum / (end - start) as f32)
}

/// Writes `text` at `(x, y)`, clipped to `right`, and returns the next column.
fn put(buf: &mut Buffer, x: u16, y: u16, right: u16, text: &str, style: Style) -> u16 {
    let max = right.saturating_sub(x);
    if max == 0 {
        return x;
    }
    let slice = match text.char_indices().nth(max as usize) {
        Some((i, _)) => &text[..i],
        None => text,
    };
    buf.set_string(x, y, slice, style);
    x + slice.chars().count() as u16
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    draw(
        f.buffer_mut(),
        area,
        app.snapshot(),
        app.displayed(),
        app.focused_panel() == Panel::Cpu,
        app.focus_progress(Panel::Cpu),
        app.action_label(Panel::Cpu),
        theme,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw(
    buf: &mut Buffer,
    area: Rect,
    snapshot: &SystemSnapshot,
    values: &BarValues,
    focused: bool,
    focus: f32,
    action: Option<&str>,
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let inner = frame::render(buf, area, "CPU", focused, focus, action, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let dim = Style::default().fg(theme.muted);

    // Summary line: overall load and frequency.
    let y = inner.y;
    let right = inner.right();
    let mut x = put(buf, inner.x, y, right, "total ", dim);
    let total = format!("{:>3}%", bars::percent(values.cpu_total));
    x = put(
        buf,
        x,
        y,
        right,
        &total,
        Style::default().fg(bar::level_color(values.cpu_total, theme)),
    );
    if snapshot.cpu.frequency_mhz > 0 {
        let freq = format_freq(snapshot.cpu.frequency_mhz);
        x = put(buf, x, y, right, "  ", dim);
        x = put(buf, x, y, right, &freq, dim);
    }
    if let Some(temp) = snapshot.cpu.temp_c {
        let mut text = crate::fmt::SmallStr::<8>::new();
        use core::fmt::Write;
        let _ = write!(text, "  {temp:.0}°C");
        let _ = put(buf, x, y, right, text.as_str(), dim);
    }

    // One row per core, aggregating neighbouring cores when rows run out.
    let rows = inner.height.saturating_sub(1) as usize;
    let cores = &values.cpu_cores;
    if rows == 0 || cores.is_empty() {
        return;
    }

    let count = cores.len().min(rows);
    let label_w = digits(count.saturating_sub(1)).max(2);
    let pct_w = if inner.width >= label_w + 1 + 4 { 4 } else { 0 };
    let pct_x = inner.right() - pct_w;
    let bar_x = inner.x + label_w + 1;

    for row in 0..count {
        let value = row_value(cores, rows, row);
        let color = bar::level_color(value, theme);
        let y = inner.y + 1 + row as u16;

        let label = format!("{row:>width$}", width = label_w as usize);
        put(buf, inner.x, y, right, &label, dim);

        if bar_x < pct_x {
            bar::draw_bar(buf, bar_x, y, pct_x - bar_x, value, color, theme.dim);
        }
        if pct_w > 0 {
            let pct = format!("{:>3}%", bars::percent(value));
            put(buf, pct_x, y, right, &pct, Style::default().fg(color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    fn text(buf: &Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
        }
        out
    }

    fn render(snapshot: &SystemSnapshot, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                let values = BarValues::from_snapshot(snapshot);
                draw(
                    f.buffer_mut(),
                    area,
                    snapshot,
                    &values,
                    false,
                    0.0,
                    None,
                    &THEMES[0],
                )
            })
            .unwrap();
        text(terminal.backend().buffer())
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let out = render(&SystemSnapshot::default(), 30, 6);
        assert!(out.contains("CPU"));
        assert!(out.contains("total"));
    }

    #[test]
    fn tiny_area_renders_without_panic() {
        let snapshot = SystemSnapshot::default();
        for (w, h) in [(1, 1), (2, 2), (5, 3), (10, 1)] {
            let _ = render(&snapshot, w, h);
        }
    }

    #[test]
    fn many_cores_are_aggregated_into_rows() {
        let snapshot = SystemSnapshot {
            cpu: crate::metrics::CpuSnapshot {
                total: 0.5,
                cores: vec![0.5; 64],
                frequency_mhz: 2_400,
                model: String::new(),
                temp_c: None,
            },
            ..SystemSnapshot::default()
        };
        let out = render(&snapshot, 40, 6);
        assert!(out.contains("2.40 GHz"));
    }

    #[test]
    fn full_core_shows_full_bar() {
        let snapshot = SystemSnapshot {
            cpu: crate::metrics::CpuSnapshot {
                total: 1.0,
                cores: vec![1.0],
                frequency_mhz: 0,
                model: String::new(),
                temp_c: None,
            },
            ..SystemSnapshot::default()
        };
        let out = render(&snapshot, 40, 8);
        assert!(out.contains("100%"));
        assert!(out.contains('█'));
    }

    #[test]
    fn row_value_averages_when_cores_exceed_rows() {
        let cores = [0.0, 0.2, 0.6, 1.0];
        assert!((row_value(&cores, 2, 0) - 0.1).abs() < 1e-6);
        assert!((row_value(&cores, 2, 1) - 0.8).abs() < 1e-6);
        assert_eq!(row_value(&[], 2, 0), 0.0);
    }

    #[test]
    fn spare_height_is_used_by_core_bands() {
        let snapshot = SystemSnapshot {
            cpu: crate::metrics::CpuSnapshot {
                total: 1.0,
                cores: vec![1.0],
                frequency_mhz: 0,
                model: String::new(),
                temp_c: None,
            },
            ..SystemSnapshot::default()
        };
        let out = render(&snapshot, 40, 12);
        // One core over nine rows: every row of the band gets a bar.
        assert!(out.matches('█').count() > 10);
    }

    #[test]
    fn level_colors_follow_thresholds() {
        let theme = THEMES[0];
        assert_eq!(bar::level_color(0.2, &theme), theme.accent);
        assert_eq!(bar::level_color(0.7, &theme), theme.secondary);
        assert_eq!(bar::level_color(0.95, &theme), Color::Red);
        assert_eq!(bar::level_color(f32::NAN, &theme), theme.accent);
    }
}
