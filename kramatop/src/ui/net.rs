//! Network throughput panel.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Widget};

use crate::app::App;
use crate::metrics::{NetInterface, NetworkSnapshot};
use crate::theme::Theme;
use crate::ui::memory::human_bytes;

/// Formats a byte rate with a per-second suffix: `1536.0` -> `1.5 KiB/s`.
fn human_rate(bytes_per_sec: f32) -> String {
    let bytes = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec as u64
    } else {
        0
    };
    format!("{}/s", human_bytes(bytes))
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

/// Writes `text` right-aligned to `right`, clipped from the left when it does
/// not fit, and returns the leftmost column it used.
fn put_right(buf: &mut Buffer, y: u16, left: u16, right: u16, text: &str, style: Style) -> u16 {
    let width = right.saturating_sub(left);
    if width == 0 || text.is_empty() {
        return right;
    }
    let len = text.chars().count() as u16;
    let (slice, x) = if len > width {
        // Keep the tail (the unit and "/s") rather than cutting it off.
        let skip = (len - width) as usize;
        let start = text
            .char_indices()
            .nth(skip)
            .map(|(i, _)| i)
            .unwrap_or(text.len());
        (&text[start..], left)
    } else {
        (text, right - len)
    };
    buf.set_string(x, y, slice, style);
    x
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    draw(f.buffer_mut(), area, &app.snapshot().net, theme);
}

fn draw(buf: &mut Buffer, area: Rect, net: &NetworkSnapshot, theme: &Theme) {
    // Block indexes the buffer directly, so never hand it an out-of-bounds area.
    let area = area.intersection(buf.area);
    if area.width == 0 || area.height == 0 {
        return;
    }

    let block = Block::bordered()
        .border_style(Style::default().fg(theme.dim))
        .title(Span::styled(" NET ", Style::default().fg(theme.accent)));
    let inner = block.inner(area);
    block.render(area, buf);

    // Direct buffer writes below bypass the widget, so stay inside the buffer.
    let inner = inner.intersection(buf.area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let right = inner.right();
    let dim = Style::default().fg(theme.dim);
    let secondary = Style::default().fg(theme.secondary);
    let accent = Style::default().fg(theme.accent);

    // Aggregate rates on the first two rows.
    let y = inner.y;
    put(buf, inner.x, y, right, "↓ rx", secondary);
    put_right(buf, y, inner.x, right, &human_rate(net.rx_rate), accent);

    if inner.height > 1 {
        let y = inner.y + 1;
        put(buf, inner.x, y, right, "↑ tx", secondary);
        put_right(buf, y, inner.x, right, &human_rate(net.tx_rate), accent);
    }

    // One row per interface; the busiest win when there are more than fit.
    let rows = inner.height.saturating_sub(2) as usize;
    if rows == 0 || net.interfaces.is_empty() {
        return;
    }

    let mut interfaces: Vec<&NetInterface> = net.interfaces.iter().collect();
    if interfaces.len() > rows {
        interfaces.sort_by(|a, b| {
            let a = a.rx_rate + a.tx_rate;
            let b = b.rx_rate + b.tx_rate;
            b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
        });
        interfaces.truncate(rows);
    }

    for (row, interface) in interfaces.iter().enumerate() {
        let y = inner.y + 2 + row as u16;

        let rates = format!(
            "↓ {} ↑ {}",
            human_rate(interface.rx_rate),
            human_rate(interface.tx_rate)
        );
        let rates_x = put_right(buf, y, inner.x, right, &rates, secondary);

        // Cumulative totals sit dimmer to the left of the rates when they fit.
        let totals = format!(
            "{} / {}",
            human_bytes(interface.rx_total),
            human_bytes(interface.tx_total)
        );
        let totals_x = put_right(buf, y, inner.x, rates_x.saturating_sub(1), &totals, dim);

        put(
            buf,
            inner.x,
            y,
            totals_x.saturating_sub(1),
            &interface.name,
            accent,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::Config;
    use crate::metrics::{Metrics, SystemSnapshot};

    struct FixedNet(NetworkSnapshot);

    impl Metrics for FixedNet {
        fn sample(&mut self) -> SystemSnapshot {
            SystemSnapshot {
                net: self.0.clone(),
                ..SystemSnapshot::default()
            }
        }
    }

    fn app(net: NetworkSnapshot) -> App {
        App::new(Box::new(FixedNet(net)), Config::default())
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

    fn interface(name: &str, rx_rate: f32, tx_rate: f32) -> NetInterface {
        NetInterface {
            name: name.to_string(),
            rx_total: 2 * 1024,
            tx_total: 1024,
            rx_rate,
            tx_rate,
        }
    }

    #[test]
    fn rate_formatter_appends_per_second() {
        assert_eq!(human_rate(0.0), "0 B/s");
        assert_eq!(human_rate(1024.0), "1.0 KiB/s");
        assert_eq!(human_rate(1536.0), "1.5 KiB/s");
        assert_eq!(human_rate(f32::NAN), "0 B/s");
        assert_eq!(human_rate(-4.0), "0 B/s");
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let text = render_to_string(&app(NetworkSnapshot::default()), 40, 8);
        assert!(text.contains("NET"));
        assert!(text.contains("rx"));
        assert!(text.contains("tx"));
    }

    #[test]
    fn populated_snapshot_shows_interface_and_rates() {
        let net = NetworkSnapshot {
            interfaces: vec![interface("eth0", 1536.0, 512.0)],
            rx_rate: 1536.0,
            tx_rate: 512.0,
        };
        let text = render_to_string(&app(net), 60, 10);
        assert!(text.contains("eth0"));
        assert!(text.contains("1.5 KiB/s"));
        assert!(text.contains("512 B/s"));
    }

    #[test]
    fn busiest_interfaces_are_kept_when_rows_run_out() {
        let net = NetworkSnapshot {
            interfaces: vec![
                interface("slow0", 1.0, 0.0),
                interface("fast0", 4096.0, 0.0),
            ],
            ..NetworkSnapshot::default()
        };
        // Bordered height 5 leaves three inner rows: two aggregate + one iface.
        let text = render_to_string(&app(net), 60, 5);
        assert!(text.contains("fast0"));
        assert!(!text.contains("slow0"));
    }

    #[test]
    fn tiny_area_renders_without_panic() {
        let net = NetworkSnapshot {
            interfaces: vec![interface("eth0", 1536.0, 512.0)],
            rx_rate: 1536.0,
            tx_rate: 512.0,
        };
        let app = app(net);
        for (w, h) in [(1, 1), (2, 2), (3, 4), (10, 2), (5, 10)] {
            let _ = render_to_string(&app, w, h);
        }
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(NetworkSnapshot::default()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }

    #[test]
    fn offscreen_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(NetworkSnapshot::default()),
                    Rect::new(40, 20, 10, 5),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }
}
