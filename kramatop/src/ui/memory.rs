//! RAM and swap bars.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, Borders};

use super::bar;
use crate::app::App;
use crate::theme::Theme;

/// Binary unit suffixes, from bytes to gibibytes.
const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];

/// Formats a byte count with binary units: `1024` -> `1.0 KiB`.
pub(crate) fn human_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{:.1} {}", value, UNITS[unit])
}

/// Fill ratio, treating a zero total as empty instead of dividing by it.
fn ratio(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used as f64 / total as f64).clamp(0.0, 1.0) as f32
    }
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
        Style::default().fg(theme.dim),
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

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.dim))
        .title(" RAM ")
        .title_style(Style::default().fg(theme.accent));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let ram = ratio(memory.used, memory.total);
    let ram_label = format!(
        "RAM {} / {} ({:.0}%)",
        human_bytes(memory.used),
        human_bytes(memory.total),
        ram * 100.0
    );
    let swap = ratio(memory.swap_used, memory.swap_total);
    let swap_label = format!(
        "SWAP {} / {} ({:.0}%)",
        human_bytes(memory.swap_used),
        human_bytes(memory.swap_total),
        swap * 100.0
    );

    let buf = f.buffer_mut();

    // One row per metric; any extra height stays free for the process table.
    draw_entry(
        buf,
        Rect { height: 1, ..inner },
        &ram_label,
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
            &swap_label,
            swap,
            bar::level_color(swap, theme),
            theme,
        );
    }
    if inner.height > 2 {
        let cached = ratio(memory.cached, memory.total);
        let cached_label = format!(
            "CACHE {} / {} ({:.0}%)",
            human_bytes(memory.cached),
            human_bytes(memory.total),
            cached * 100.0
        );
        draw_entry(
            buf,
            Rect {
                y: inner.y + 2,
                height: 1,
                ..inner
            },
            &cached_label,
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
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let text = render_to_string(&app(MemorySnapshot::default()), 40, 12);
        assert!(text.contains("RAM"));
        assert!(text.contains("SWAP"));
        assert!(text.contains("0 B"));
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
        assert!(text.contains("2.0 GiB"));
        assert!(text.contains("8.0 GiB"));
        assert!(text.contains("512.0 MiB"));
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
        // Nine rows below the two labels are filled with empty-bar blocks.
        assert!(text.matches('░').count() > 8);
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
