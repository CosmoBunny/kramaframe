//! RAM and swap bars.

use core::fmt;

use super::bar;
use crate::app::App;
use crate::fmt::SmallStr;
use crate::layout::Panel;
use crate::theme::Theme;
use crate::ui::frame;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

/// Binary unit suffixes, from bytes to gibibytes.
const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];

/// Writes a byte count with binary units: `1024` -> `1.0     K`.
pub(crate) fn write_human_bytes<W: fmt::Write>(out: &mut W, bytes: u64) -> fmt::Result {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    // Fixed-width value/unit columns: `43.4    K`, `222.4   M`.
    write!(out, "{value:<6.1}{:>3}", UNITS[unit])
}

/// Compact byte count for dense tables: `1024` -> `1.0 K`, keeping the unit
/// right next to the value so the row reads as one number.
pub fn human_bytes_compact(bytes: u64) -> String {
    let full = human_bytes(bytes);
    let mut parts = full.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(value), Some(unit)) => format!("{value} {unit}"),
        _ => full,
    }
}

/// Formats a byte count with binary units: `1024` -> `1.0     K`.
pub(crate) fn human_bytes(bytes: u64) -> String {
    let mut out = String::new();
    let _ = write_human_bytes(&mut out, bytes);
    out
}

/// Writes the label of one RAM/swap/cache bar with an eased percentage.
fn write_entry_label<W: fmt::Write>(
    out: &mut W,
    name: &str,
    used: u64,
    total: u64,
    value: f32,
) -> fmt::Result {
    out.write_str(name)?;
    out.write_str(" ")?;
    write_human_bytes(out, used)?;
    out.write_str(" / ")?;
    write_human_bytes(out, total)?;
    write!(out, " ({}%)", crate::bars::percent(value))
}

/// Display width of an entry label, used by the frame signature.
pub(crate) fn entry_label_len(name: &str, used: u64, total: u64, value: f32) -> usize {
    struct Counter(usize);
    impl fmt::Write for Counter {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 += s.chars().count();
            Ok(())
        }
    }
    let mut counter = Counter(0);
    let _ = write_entry_label(&mut counter, name, used, total, value);
    counter.0
}

/// Cells left for the bar on the label row of an entry of `area_width`.
pub(crate) fn entry_bar_width(area_width: u16, label_len: usize) -> u16 {
    let used = label_len.min(area_width as usize) as u16;
    area_width.saturating_sub(used.saturating_add(1))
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

/// Draws one labelled bar in `area`, using every row of the band.
fn draw_entry(buf: &mut Buffer, area: Rect, label: &str, value: f32, color: Color, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let y = area.y;
    let x = put(
        buf,
        area.x,
        y,
        area.right(),
        label,
        Style::default().fg(theme.muted),
    );

    // The label sits on the first row; the bar fills what is left of it and
    // the full width of any rows below.
    let bar_x = x.saturating_add(1);
    if bar_x < area.right() {
        bar::draw_bar(buf, bar_x, y, area.right() - bar_x, value, color, theme.dim);
    }
    for row in 1..area.height {
        bar::draw_bar(buf, area.x, y + row, area.width, value, color, theme.dim);
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let memory = app.snapshot().memory;
    let values = app.displayed();
    let buf = f.buffer_mut();

    let inner = frame::render(
        buf,
        area,
        "RAM",
        app.focused_panel() == Panel::Ram,
        app.focus_progress(Panel::Ram),
        app.action_labels(Panel::Ram),
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let ram = values.ram;
    let mut ram_label = SmallStr::<64>::new();
    let _ = write_entry_label(&mut ram_label, "RAM", memory.used, memory.total, ram);
    let swap = values.swap;
    let mut swap_label = SmallStr::<64>::new();
    let _ = write_entry_label(
        &mut swap_label,
        "SWAP",
        memory.swap_used,
        memory.swap_total,
        swap,
    );

    // One row per metric; any extra height stays free for the process table.
    draw_entry(
        buf,
        Rect { height: 1, ..inner },
        ram_label.as_str(),
        ram,
        bar::level_color(ram, theme),
        theme,
    );
    if inner.height > 1 {
        draw_entry(
            buf,
            Rect {
                y: inner.y + 1,
                height: 1,
                ..inner
            },
            swap_label.as_str(),
            swap,
            bar::level_color(swap, theme),
            theme,
        );
    }
    if inner.height > 2 {
        let cached = values.cached;
        let mut cached_label = SmallStr::<64>::new();
        let _ = write_entry_label(
            &mut cached_label,
            "CACHE",
            memory.cached,
            memory.total,
            cached,
        );
        draw_entry(
            buf,
            Rect {
                y: inner.y + 2,
                height: 1,
                ..inner
            },
            cached_label.as_str(),
            cached,
            theme.dim,
            theme,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::Config;
    use crate::metrics::{MemorySnapshot, Metrics, SystemSnapshot};

    struct FixedMemory(MemorySnapshot);

    impl Metrics for FixedMemory {
        fn sample(&mut self) -> SystemSnapshot {
            SystemSnapshot {
                memory: self.0,
                ..SystemSnapshot::default()
            }
        }
    }

    fn app(memory: MemorySnapshot) -> App {
        App::new(Box::new(FixedMemory(memory)), Config::default())
    }

    fn render_to_string(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render(frame, app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn byte_formatter_uses_binary_units() {
        assert_eq!(human_bytes(0), "0.0     B");
        assert_eq!(human_bytes(512), "512.0   B");
        assert_eq!(human_bytes(1024), "1.0     K");
        assert_eq!(human_bytes(1536), "1.5     K");
        assert_eq!(human_bytes(1024 * 1024), "1.0     M");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0     G");
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let text = render_to_string(&app(MemorySnapshot::default()), 40, 12);
        assert!(text.contains("RAM"));
        assert!(text.contains("SWAP"));
        assert!(text.contains("0.0     B"));
    }

    #[test]
    fn populated_snapshot_shows_human_readable_sizes() {
        let memory = MemorySnapshot {
            total: 8 * 1024 * 1024 * 1024,
            used: 2 * 1024 * 1024 * 1024,
            swap_total: 2 * 1024 * 1024 * 1024,
            swap_used: 512 * 1024 * 1024,
            cached: 0,
        };
        let text = render_to_string(&app(memory), 60, 12);
        assert!(text.contains("2.0     G"));
        assert!(text.contains("8.0     G"));
        assert!(text.contains("512.0   M"));
        assert!(text.contains("25%"));
    }

    #[test]
    fn tiny_areas_render_without_panic() {
        let app = app(MemorySnapshot::default());
        for (w, h) in [(1, 1), (2, 2), (5, 3), (20, 1)] {
            let _ = render_to_string(&app, w, h);
        }
    }

    #[test]
    fn single_inner_row_shows_ram_only() {
        let text = render_to_string(&app(MemorySnapshot::default()), 40, 3);
        assert!(text.contains("RAM"));
        assert!(!text.contains("SWAP"));
    }

    #[test]
    fn tall_panel_uses_extra_rows_for_bars() {
        let text = render_to_string(&app(MemorySnapshot::default()), 40, 12);
        // Empty bars are padded with spaces after their labels.
        assert!(text.matches(' ').count() > 8);
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(MemorySnapshot::default()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }
}
