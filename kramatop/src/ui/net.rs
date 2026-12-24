//! Network panel: one monitor-style scrolling row per interface.

use core::fmt::Write as _;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::config::GraphStyle;
use crate::fmt::SmallStr;
use crate::layout::Panel;
use crate::metrics::NetInterface;
use crate::theme::Theme;
use crate::ui::frame;
use crate::ui::graph;
use crate::ui::graphs::{cell_columns, halves, line_from};
use crate::ui::memory::human_bytes_compact;

/// Fixed 1 MB/s axis for both directions: the graph position never rescales
/// with traffic, so rows stay comparable and still.
const NET_GRAPH_MAX: f32 = 1024.0 * 1024.0;

/// Smallest row that still carries totals and both rates.
const MIN_ROW_HEIGHT: u16 = 4;
/// Number of rows drawn at most, matching the process monitor.
const MAX_ROWS: usize = 4;

/// Units for compact byte rates.
const UNITS: [&str; 5] = ["", "K", "M", "G", "T"];

/// Formats a byte rate like `6MB/s`, `2MB/s` or `0B/s`.
pub(crate) fn compact_rate(bytes_per_sec: f32) -> String {
    let bytes = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec as u64
    } else {
        0
    };
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 10.0 || value.fract() == 0.0 {
        format!("{value:.0}{}B/s", UNITS[unit])
    } else {
        format!("{value:.1}{}B/s", UNITS[unit])
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let focused = app.focused_panel() == Panel::Net;
    let inner = frame::render(
        f.buffer_mut(),
        area,
        "NET",
        focused,
        app.focus_progress(Panel::Net),
        app.action_labels(Panel::Net),
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let border = frame::border_color(theme, focused, app.focus_progress(Panel::Net));
    draw_rows(
        f.buffer_mut(),
        inner,
        app,
        &app.snapshot().net.interfaces,
        theme,
        border,
    );
}

/// Horizontal divider teeing into the panel's own borders.
fn draw_divider(buf: &mut Buffer, area: Rect, y: u16, border: Color) {
    let style = Style::default().fg(border);
    put(buf, area.x.saturating_sub(1), y, "├", style);
    for x in area.x..area.right() {
        put(buf, x, y, "─", style);
    }
    put(buf, area.right(), y, "┤", style);
}

fn draw_rows(
    buf: &mut Buffer,
    inner: Rect,
    app: &App,
    interfaces: &[NetInterface],
    theme: &Theme,
    border: Color,
) {
    if inner.width < 12 || inner.height < MIN_ROW_HEIGHT || interfaces.is_empty() {
        return;
    }
    let available = inner.height as usize;
    let fit = ((available + 1) / (MIN_ROW_HEIGHT as usize + 1)).max(1);
    let rows = interfaces.len().min(fit).min(MAX_ROWS);
    if rows == 0 {
        return;
    }

    // Order by cumulative bytes moved (most used first), not by momentary
    // speed, so the rows stay stable and the heaviest interfaces are shown.
    let mut visible: Vec<&NetInterface> = interfaces.iter().collect();
    visible.sort_by(|left, right| {
        let total_left = left.rx_total.saturating_add(left.tx_total);
        let total_right = right.rx_total.saturating_add(right.tx_total);
        total_right
            .cmp(&total_left)
            .then(left.name.cmp(&right.name))
    });
    visible.truncate(rows);

    let gaps = rows.saturating_sub(1);
    let content = available.saturating_sub(gaps);
    let base = content / rows;
    let extra = content % rows;

    let mut y = inner.y;
    for (index, interface) in visible.iter().enumerate() {
        let height = base + usize::from(index < extra);
        if height == 0 {
            break;
        }
        let row = Rect::new(inner.x, y, inner.width, height as u16);
        let sidebar_w = (row.width / 2)
            .clamp(18, 26)
            .min(row.width.saturating_sub(6));
        let sidebar_x = row.right() - sidebar_w;
        let graph_area = Rect {
            width: sidebar_x.saturating_sub(row.x),
            ..row
        };
        draw_interface_graph(
            buf,
            graph_area,
            app.history().net_track(&interface.name),
            theme,
        );
        draw_sidebar(buf, sidebar_x, row, interface, theme, border);
        y += height as u16;
        if index + 1 < rows {
            draw_divider(buf, inner, y, border);
            y += 1;
        }
    }

    if interfaces.len() > rows {
        let mut text = SmallStr::<16>::new();
        let _ = write!(text, "[{rows} of {}]", interfaces.len());
        let width = text.as_str().chars().count() as u16;
        let x = inner.x + inner.width.saturating_sub(width) / 2;
        buf.set_stringn(
            x,
            inner.bottom(),
            text.as_str(),
            width as usize,
            Style::default().fg(theme.muted),
        );
    }
}

/// Mirrored upload/download history: ↑ tx grows up, ↓ rx hangs down.
/// Zero traffic is drawn as a continuous `▁` / `▔` baseline so the plot never
/// looks empty, and higher rates raise the bars from that floor.
fn draw_interface_graph(
    buf: &mut Buffer,
    area: Rect,
    track: Option<&crate::history::NetTrack>,
    theme: &Theme,
) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    let (top, bottom) = halves(area);
    if top.height > 0 {
        let baseline = crate::theme::blend(theme.background, theme.accent, 0.35);
        for x in top.x..top.right() {
            let cell = &mut buf[(x, top.bottom() - 1)];
            cell.set_symbol("▁");
            cell.set_style(Style::default().fg(baseline));
        }
        if let Some(track) = track {
            let columns = cell_columns(&track.tx, top, GraphStyle::Eighths);
            graph::render_ranged(
                buf,
                top,
                &[line_from(&columns, theme.accent, theme)],
                0.0,
                NET_GRAPH_MAX,
                GraphStyle::Eighths,
                false,
            );
        }
    }
    if bottom.height > 0 {
        let baseline = crate::theme::blend(theme.background, theme.secondary, 0.35);
        for x in bottom.x..bottom.right() {
            let cell = &mut buf[(x, bottom.y)];
            cell.set_symbol("▔");
            cell.set_style(Style::default().fg(baseline));
        }
        if let Some(track) = track {
            let columns = cell_columns(&track.rx, bottom, GraphStyle::Eighths);
            graph::render_ranged(
                buf,
                bottom,
                &[line_from(&columns, theme.secondary, theme)],
                0.0,
                NET_GRAPH_MAX,
                GraphStyle::Eighths,
                true,
            );
        }
    }
}

/// Compact sidebar box centered in the row, like the CPU thread box.
#[allow(clippy::too_many_arguments)]
fn draw_sidebar(
    buf: &mut Buffer,
    x: u16,
    area: Rect,
    interface: &NetInterface,
    theme: &Theme,
    border_color: Color,
) {
    let right = area.right();
    if x + 4 >= right || area.height < 3 {
        return;
    }
    let box_height = area.height.min(4);
    let top = area.y + area.height.saturating_sub(box_height) / 2;
    let bottom = top + box_height - 1;
    let border = Style::default().fg(border_color);

    // Top border: `┌[wlp3]────┤`.
    put(buf, x, top, "┌", border);
    let mut label = SmallStr::<32>::new();
    let _ = write!(label, "[{}]", interface.name);
    let room = right.saturating_sub(x + 1) as usize;
    let clipped = clip(label.as_str(), room);
    buf.set_stringn(x + 1, top, clipped, room, Style::default().fg(theme.accent));
    for fill in (x + 1 + clipped.chars().count() as u16)..right {
        put(buf, fill, top, "─", border);
    }
    put(buf, right, top, "┤", border);

    for y in top + 1..bottom {
        put(buf, x, y, "│", border);
        put(buf, right, y, "│", border);
        for cell in x + 1..right {
            put(buf, cell, y, " ", Style::default());
        }
    }

    let field_x = x + 1;
    let field_w = right.saturating_sub(field_x) as usize;
    let mut row = top + 1;
    if row < bottom {
        let mut text = SmallStr::<48>::new();
        let _ = write!(text, "↓ {}", human_bytes_compact(interface.rx_total));
        buf.set_stringn(
            field_x,
            row,
            text.as_str(),
            field_w,
            Style::default().fg(theme.secondary),
        );
        row += 1;
    }
    if row < bottom {
        let mut text = SmallStr::<48>::new();
        let _ = write!(text, "↑ {}", human_bytes_compact(interface.tx_total));
        buf.set_stringn(
            field_x,
            row,
            text.as_str(),
            field_w,
            Style::default().fg(theme.accent),
        );
    }

    // Bottom border carries the live rates where the monitor puts the PID.
    put(buf, x, bottom, "└", border);
    let mut rates = SmallStr::<48>::new();
    let _ = write!(
        rates,
        "↑ {} | ↓ {}",
        compact_rate(interface.tx_rate),
        compact_rate(interface.rx_rate)
    );
    let room = right.saturating_sub(x + 1) as usize;
    let clipped = clip(rates.as_str(), room);
    buf.set_stringn(
        x + 1,
        bottom,
        clipped,
        room,
        Style::default().fg(theme.muted),
    );
    for fill in (x + 1 + clipped.chars().count() as u16)..right {
        put(buf, fill, bottom, "─", border);
    }
    put(buf, right, bottom, "┤", border);
}

fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style) {
    if x < buf.area.right() && y < buf.area.bottom() {
        buf.set_string(x, y, text, style);
    }
}

fn clip(text: &str, width: usize) -> &str {
    match text.char_indices().nth(width) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::Config;
    use crate::metrics::{Metrics, NetworkSnapshot, SystemSnapshot};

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
            rx_total: 15 * 1024 * 1024 * 1024,
            tx_total: 2 * 1024 * 1024,
            rx_rate,
            tx_rate,
        }
    }

    #[test]
    fn rate_formatter_is_compact() {
        assert_eq!(compact_rate(0.0), "0B/s");
        assert_eq!(compact_rate(1024.0), "1KB/s");
        assert_eq!(compact_rate(6.0 * 1024.0 * 1024.0), "6MB/s");
        assert_eq!(compact_rate(2.5 * 1024.0 * 1024.0), "2.5MB/s");
        assert_eq!(compact_rate(f32::NAN), "0B/s");
        assert_eq!(compact_rate(-4.0), "0B/s");
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let text = render_to_string(&app(NetworkSnapshot::default()), 60, 20);
        assert!(text.contains("NET"));
    }

    #[test]
    fn populated_snapshot_shows_interface_row_and_rates() {
        let net = NetworkSnapshot {
            interfaces: vec![interface(
                "wlp3",
                2.0 * 1024.0 * 1024.0,
                6.0 * 1024.0 * 1024.0,
            )],
            rx_rate: 2.0 * 1024.0 * 1024.0,
            tx_rate: 6.0 * 1024.0 * 1024.0,
        };
        let text = render_to_string(&app(net), 60, 16);
        assert!(text.contains("[wlp3]"), "{text}");
        assert!(text.contains("↑ 6MB/s | ↓ 2MB/s"), "{text}");
        assert!(text.contains("↓ 15.0 G"), "{text}");
        assert!(text.contains("↑ 2.0 M"), "{text}");
        assert!(
            text.contains("└↑ 6MB/s | ↓ 2MB/s"),
            "live rates should sit on the bottom border: {text}"
        );
    }

    #[test]
    fn zero_traffic_draws_a_full_width_baseline() {
        let theme = &crate::theme::THEMES[0];
        let track = crate::history::NetTrack {
            name: "lo".into(),
            ..crate::history::NetTrack::default()
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 8));
        draw_interface_graph(&mut buf, Rect::new(0, 0, 20, 8), Some(&track), theme);
        let (top, bottom) = halves(Rect::new(0, 0, 20, 8));
        for x in 0..20 {
            assert_eq!(buf[(x, top.bottom() - 1)].symbol(), "▁");
            assert_eq!(buf[(x, bottom.y)].symbol(), "▔");
        }
    }

    #[test]
    fn multiple_rows_share_dividers() {
        let net = NetworkSnapshot {
            interfaces: vec![interface("wlp3", 2048.0, 1024.0), interface("lo", 0.0, 0.0)],
            ..NetworkSnapshot::default()
        };
        let text = render_to_string(&app(net), 60, 16);
        assert!(text.contains("[wlp3]"), "{text}");
        assert!(text.contains("[lo]"), "{text}");
        assert!(text.contains("├"), "shared dividers expected: {text}");
    }

    #[test]
    fn interfaces_are_ordered_by_cumulative_data_not_speed() {
        let mut quiet_heavy = interface("heavy", 0.0, 0.0);
        quiet_heavy.rx_total = 100 * 1024 * 1024;
        let mut busy_light = interface("light", 4096.0, 4096.0);
        busy_light.rx_total = 1024;
        let net = NetworkSnapshot {
            interfaces: vec![busy_light, quiet_heavy],
            ..NetworkSnapshot::default()
        };
        let text = render_to_string(&app(net), 60, 16);
        let heavy = text.find("[heavy]").expect("heavy interface");
        let light = text.find("[light]").expect("light interface");
        assert!(heavy < light, "most data used comes first: {text}");
    }

    #[test]
    fn most_used_interfaces_are_kept_when_rows_run_out() {
        let mut low_data = interface("fastspeed", 4096.0, 0.0);
        low_data.rx_total = 1;
        let mut high_data = interface("heavy", 0.0, 0.0);
        high_data.rx_total = 100 * 1024 * 1024;
        let net = NetworkSnapshot {
            interfaces: vec![low_data, high_data],
            ..NetworkSnapshot::default()
        };
        let text = render_to_string(&app(net), 60, 9);
        assert!(text.contains("[heavy]"), "{text}");
        assert!(!text.contains("[fastspeed]"), "{text}");
    }

    #[test]
    fn tiny_areas_render_without_panic() {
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
