//! Host, uptime and load average header.

use std::sync::OnceLock;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Widget};

use crate::app::App;
use crate::metrics::SystemSnapshot;
use crate::theme::Theme;

/// Reads a one-line `/proc` file, trimming the trailing newline.
fn read_proc(path: &str) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
}

/// Hostname, read once from procfs and cached for the process lifetime.
fn hostname() -> &'static str {
    static HOSTNAME: OnceLock<String> = OnceLock::new();
    HOSTNAME.get_or_init(|| {
        read_proc("/proc/sys/kernel/hostname").unwrap_or_else(|| "localhost".to_string())
    })
}

/// Kernel release, read once from procfs and cached for the process lifetime.
fn kernel_release() -> &'static str {
    static RELEASE: OnceLock<String> = OnceLock::new();
    RELEASE.get_or_init(|| {
        read_proc("/proc/sys/kernel/osrelease").unwrap_or_else(|| "unknown".to_string())
    })
}

/// Formats an uptime in seconds as either `04:12` or `3d 04:12`.
fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours:02}:{mins:02}")
    } else {
        format!("{hours:02}:{mins:02}")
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

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let theme = app.theme();
    draw(f.buffer_mut(), area, app.snapshot(), &theme);
}

fn draw(buf: &mut Buffer, area: Rect, snapshot: &SystemSnapshot, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let block = Block::bordered()
        .border_style(Style::default().fg(theme.dim))
        .title(Span::styled(
            " kramatop ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    block.render(area, buf);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let dim = Style::default().fg(theme.dim);
    let value = Style::default().fg(theme.secondary);
    let y = inner.y;
    let right = inner.right();
    let mut x = inner.x;

    x = put(
        buf,
        x,
        y,
        right,
        hostname(),
        Style::default().fg(theme.accent),
    );
    x = put(buf, x, y, right, "  ", dim);
    x = put(buf, x, y, right, kernel_release(), dim);

    let uptime = format_uptime(snapshot.uptime_secs);
    x = put(buf, x, y, right, "  up ", dim);
    x = put(buf, x, y, right, &uptime, value);

    let load = format!(
        "{:.2} {:.2} {:.2}",
        snapshot.load[0], snapshot.load[1], snapshot.load[2]
    );
    x = put(buf, x, y, right, "  load ", dim);
    let _ = put(buf, x, y, right, &load, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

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
                draw(f.buffer_mut(), area, snapshot, &THEMES[0])
            })
            .unwrap();
        text(terminal.backend().buffer())
    }

    #[test]
    fn uptime_formats_clock_and_days() {
        assert_eq!(format_uptime(0), "00:00");
        assert_eq!(format_uptime(3_600 + 12 * 60), "01:12");
        assert_eq!(format_uptime(3 * 86_400 + 4 * 3_600 + 12 * 60), "3d 04:12");
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let out = render(&SystemSnapshot::default(), 100, 3);
        assert!(out.contains("up"));
        assert!(out.contains("load"));
    }

    #[test]
    fn shows_uptime_and_load_average() {
        let snapshot = SystemSnapshot {
            uptime_secs: 3 * 86_400 + 4 * 3_600 + 12 * 60,
            load: [1.23, 1.10, 0.98],
            ..SystemSnapshot::default()
        };
        let out = render(&snapshot, 100, 3);
        assert!(out.contains("3d 04:12"));
        assert!(out.contains("1.23 1.10 0.98"));
    }

    #[test]
    fn zero_size_area_is_a_noop() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 0, 0));
        draw(
            &mut buf,
            Rect::new(0, 0, 0, 0),
            &SystemSnapshot::default(),
            &THEMES[0],
        );
    }
}
