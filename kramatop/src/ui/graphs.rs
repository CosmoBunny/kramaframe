//! The four graph panels: networking, GPU, CPU and RAM history.
//!
//! CPU and RAM graphs are mirrored around the middle: the upper half grows
//! from the midline upward (usage) and the lower half hangs from the midline
//! downward (temperature, page cache).

use core::fmt::Write;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::history::{History, Series};
use crate::layout::Panel;
use crate::theme::{Theme, blend};
use crate::ui::frame;
use crate::ui::graph::{self, Line};

/// Most per-core lines drawn in the CPU graph.
const MAX_CORES: usize = 8;

/// Lowest network scale, so an idle link does not turn noise into mountains.
const NET_FLOOR: f32 = 1024.0;

/// Which history a graph panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphKind {
    Net,
    Gpu,
    Cpu,
    Ram,
}

impl GraphKind {
    pub fn title(self) -> &'static str {
        match self {
            GraphKind::Net => "NET GRAPH",
            GraphKind::Gpu => "GPU GRAPH",
            GraphKind::Cpu => "CPU GRAPH",
            GraphKind::Ram => "RAM GRAPH",
        }
    }

    fn panel(self) -> Panel {
        match self {
            GraphKind::Net => Panel::Net,
            GraphKind::Gpu => Panel::Gpu,
            GraphKind::Cpu => Panel::Cpu,
            GraphKind::Ram => Panel::Ram,
        }
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme, kind: GraphKind) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let panel = kind.panel();
    let buf = f.buffer_mut();
    let inner = frame::render(
        buf,
        area,
        kind.title(),
        app.focused_panel() == panel,
        app.focus_progress(panel),
        app.action_label(panel),
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let history = app.history();
    let style = app.graph_style();

    match kind {
        GraphKind::Cpu => {
            // Upper half: total + per-core usage. Lower half: package temp.
            let show_temp = history.cpu_temp.max() > 0.0 && inner.height >= 5;
            let (top, bottom) = if show_temp {
                halves(inner)
            } else {
                (inner, Rect::default())
            };

            let tints = core_tints(theme, history.cores.len());
            let mut lines = Vec::with_capacity(1 + MAX_CORES);
            lines.push(line(&history.cpu, theme.accent, theme));
            for (core, tint) in history.cores.iter().take(MAX_CORES).zip(tints) {
                lines.push(line(core, tint, theme));
            }
            graph::render_styled(buf, top, &lines, 1.0, style, false);

            if show_temp {
                let temp = [line(&history.cpu_temp, theme.secondary, theme)];
                graph::render_styled(buf, bottom, &temp, 1.0, style, true);
            }

            let mut label = SmallStr::<32>::new();
            let _ = write!(label, "total {:.0}%", last(&history.cpu) * 100.0);
            if let Some(temp) = app.snapshot().cpu.temp_c {
                let _ = write!(label, "  {temp:.0}°C");
            }
            draw_label(buf, inner, label.as_str(), theme.accent);
        }
        GraphKind::Ram => {
            // Upper half: used RAM. Lower half: page cache.
            let (top, bottom) = if inner.height >= 5 {
                halves(inner)
            } else {
                (inner, Rect::default())
            };

            graph::render_styled(
                buf,
                top,
                &[line(&history.ram, theme.accent, theme)],
                1.0,
                style,
                false,
            );
            if bottom.height > 0 {
                graph::render_styled(
                    buf,
                    bottom,
                    &[line(&history.ram_cached, theme.secondary, theme)],
                    1.0,
                    style,
                    true,
                );
            }

            let mut label = SmallStr::<32>::new();
            let _ = write!(
                label,
                "RAM {:.0}%  cached {:.0}%",
                last(&history.ram) * 100.0,
                last(&history.ram_cached) * 100.0
            );
            draw_label(buf, inner, label.as_str(), theme.accent);
        }
        GraphKind::Net => {
            let lines = [
                line(&history.net_rx, theme.accent, theme),
                line(&history.net_tx, theme.secondary, theme),
            ];
            graph::render_styled(buf, inner, &lines, net_scale(history), style, false);

            let mut label = SmallStr::<48>::new();
            let _ = write!(
                label,
                "↓ {} ↑ {}",
                human_rate(last(&history.net_rx)),
                human_rate(last(&history.net_tx))
            );
            draw_label(buf, inner, label.as_str(), theme.accent);
        }
        GraphKind::Gpu => {
            if app.snapshot().gpu.available {
                graph::render_styled(
                    buf,
                    inner,
                    &[line(&history.gpu, theme.accent, theme)],
                    1.0,
                    style,
                    false,
                );

                let mut label = SmallStr::<16>::new();
                let _ = write!(label, "{:.0}%", last(&history.gpu) * 100.0);
                draw_label(buf, inner, label.as_str(), theme.accent);
            } else {
                draw_message(buf, inner, "GPU unavailable", theme.dim);
            }
        }
    }
}

/// Splits an area into an upper and a lower half sharing the midline.
fn halves(area: Rect) -> (Rect, Rect) {
    let top_height = area.height / 2;
    (
        Rect {
            height: top_height,
            ..area
        },
        Rect {
            y: area.y + top_height,
            height: area.height - top_height,
            ..area
        },
    )
}

/// A graph line whose fill fades from a dim baseline up to `color`.
fn line<'a>(series: &'a Series, color: Color, theme: &Theme) -> Line<'a> {
    Line {
        series,
        color,
        low: blend(theme.background, color, 0.2),
    }
}

/// Newest sample in a series, or `0.0` before anything was recorded.
fn last(series: &Series) -> f32 {
    series.get(series.len().saturating_sub(1)).unwrap_or(0.0)
}

/// Scale for the network graph: the busiest of both directions, but never
/// below [`NET_FLOOR`] so idle jitter stays flat.
fn net_scale(history: &History) -> f32 {
    history
        .net_rx
        .max()
        .max(history.net_tx.max())
        .max(NET_FLOOR)
}

/// Muted colours for per-core lines, cycling between accent and secondary.
/// Entries past `count` are left dim and are ignored by the caller.
fn core_tints(theme: &Theme, count: usize) -> [Color; MAX_CORES] {
    let mut tints = [theme.dim; MAX_CORES];
    for (index, tint) in tints.iter_mut().enumerate().take(count.min(MAX_CORES)) {
        let mix = (index % 4) as f32 / 4.0;
        let base = blend(theme.accent, theme.secondary, mix);
        let shade = 0.65 + 0.1 * ((index / 2) % 3) as f32;
        *tint = blend(theme.dim, base, shade);
    }
    tints
}

/// Compact bytes-per-second label: `1024` -> `1.0 KiB/s`.
fn human_rate(bytes: f32) -> SmallStr<16> {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];

    let mut value = if bytes.is_finite() {
        bytes.max(0.0)
    } else {
        0.0
    };
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }

    let mut text = SmallStr::<16>::new();
    if unit == 0 {
        let _ = write!(text, "{value:.0} B/s");
    } else {
        let _ = write!(text, "{value:.1} {}/s", UNITS[unit]);
    }
    text
}

/// Cuts `text` to at most `width` characters without splitting a glyph.
fn clip(text: &str, width: u16) -> &str {
    match text.char_indices().nth(width as usize) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// Right-aligned label on the first row of `area`, clipped to its width.
fn draw_label(buf: &mut Buffer, area: Rect, text: &str, color: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let text = clip(text, area.width);
    let width = text.chars().count() as u16;
    let x = area.right().saturating_sub(width);
    buf.set_string(x, area.y, text, Style::default().fg(color));
}

/// Left-aligned message on the first row of `area`, clipped to its width.
fn draw_message(buf: &mut Buffer, area: Rect, text: &str, color: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    buf.set_string(
        area.x,
        area.y,
        clip(text, area.width),
        Style::default().fg(color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::{Config, GraphStyle};
    use crate::metrics::{CpuSnapshot, Metrics, NetworkSnapshot, SystemSnapshot};

    struct FixedMetrics(SystemSnapshot);

    impl Metrics for FixedMetrics {
        fn sample(&mut self) -> SystemSnapshot {
            self.0.clone()
        }
    }

    fn app(snapshot: SystemSnapshot) -> App {
        App::new(Box::new(FixedMetrics(snapshot)), Config::default())
    }

    fn render_to_string(app: &App, width: u16, height: u16, kind: GraphKind) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render(frame, app, frame.area(), &crate::theme::THEMES[0], kind))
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
    fn halves_share_the_midline() {
        let (top, bottom) = halves(Rect::new(0, 0, 10, 9));
        assert_eq!(top.height + bottom.height, 9);
        assert_eq!(top.y + top.height, bottom.y);
    }

    #[test]
    fn net_scale_has_a_floor_and_follows_the_peak() {
        let mut history = History::new();
        assert_eq!(net_scale(&history), NET_FLOOR);

        history.push(&SystemSnapshot {
            net: NetworkSnapshot {
                rx_rate: 2048.0,
                tx_rate: 512.0,
                ..NetworkSnapshot::default()
            },
            ..SystemSnapshot::default()
        });
        assert_eq!(net_scale(&history), 2048.0);

        history.push(&SystemSnapshot {
            net: NetworkSnapshot {
                rx_rate: 100.0,
                tx_rate: 4096.0,
                ..NetworkSnapshot::default()
            },
            ..SystemSnapshot::default()
        });
        assert_eq!(net_scale(&history), 4096.0);
    }

    #[test]
    fn core_tints_cycle_and_clamp() {
        let theme = crate::theme::THEMES[0];
        let tints = core_tints(&theme, 3);
        assert_ne!(tints[0], tints[1]);
        assert_ne!(tints[1], tints[2]);
        // Beyond the core count everything stays dim.
        assert_eq!(tints[3], theme.dim);

        // More cores than slots is clamped, not a panic.
        let many = core_tints(&theme, 100);
        assert_eq!(many.len(), MAX_CORES);
    }

    #[test]
    fn rate_formatter_uses_binary_units() {
        assert_eq!(human_rate(0.0).as_str(), "0 B/s");
        assert_eq!(human_rate(512.0).as_str(), "512 B/s");
        assert_eq!(human_rate(1024.0).as_str(), "1.0 KiB/s");
        assert_eq!(human_rate(1536.0).as_str(), "1.5 KiB/s");
        assert_eq!(human_rate(1024.0 * 1024.0).as_str(), "1.0 MiB/s");
        assert_eq!(human_rate(f32::NAN).as_str(), "0 B/s");
    }

    #[test]
    fn cpu_graph_renders_in_a_normal_area() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.2, 0.8],
                frequency_mhz: 0,
                temp_c: Some(65.0),
            },
            ..SystemSnapshot::default()
        };
        let text = render_to_string(&app(snapshot), 40, 12, GraphKind::Cpu);
        assert!(text.contains("CPU GRAPH"));
        assert!(text.contains("total 50%"));
        assert!(text.contains("65°C"));
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(SystemSnapshot::default()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                    GraphKind::Cpu,
                )
            })
            .unwrap();
    }

    #[test]
    fn tiny_area_does_not_panic() {
        // One cell leaves no inner area after the border.
        for (w, h, kind) in [
            (1, 1, GraphKind::Ram),
            (2, 2, GraphKind::Net),
            (3, 2, GraphKind::Gpu),
            (8, 4, GraphKind::Cpu),
        ] {
            let _ = render_to_string(&app(SystemSnapshot::default()), w, h, kind);
        }
    }

    #[test]
    fn every_graph_style_renders() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.5; 4],
                frequency_mhz: 0,
                temp_c: Some(60.0),
            },
            ..SystemSnapshot::default()
        };
        let mut app = app(snapshot);
        for kind in [
            GraphKind::Cpu,
            GraphKind::Ram,
            GraphKind::Net,
            GraphKind::Gpu,
        ] {
            for _ in 0..4 {
                let _ = render_to_string(&app, 40, 16, kind);
                app.handle_key(ratatui::crossterm::event::KeyCode::Char('g'));
            }
        }
        assert_eq!(app.graph_style(), GraphStyle::Braille);
    }
}
