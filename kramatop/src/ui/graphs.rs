//! The four graph panels: networking, GPU, CPU and RAM history.

use core::fmt::Write;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Span;
use ratatui::widgets::Block;

use crate::app::App;
use crate::fmt::SmallStr;
use crate::history::{History, Series};
use crate::theme::{Theme, blend};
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
            GraphKind::Net => " NET GRAPH ",
            GraphKind::Gpu => " GPU GRAPH ",
            GraphKind::Cpu => " CPU GRAPH ",
            GraphKind::Ram => " RAM GRAPH ",
        }
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme, kind: GraphKind) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let block = Block::bordered()
        .border_style(Style::default().fg(theme.dim))
        .title(Span::styled(
            kind.title(),
            Style::default().fg(theme.accent),
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let history = app.history();
    match kind {
        GraphKind::Cpu => {
            let tints = core_tints(theme, history.cores.len());
            let mut lines = Vec::with_capacity(1 + MAX_CORES);
            lines.push(Line {
                series: &history.cpu,
                color: theme.accent,
            });
            for (core, tint) in history.cores.iter().take(MAX_CORES).zip(tints) {
                lines.push(Line {
                    series: core,
                    color: tint,
                });
            }
            graph::render(f.buffer_mut(), inner, &lines, 1.0);

            let mut label = SmallStr::<16>::new();
            let _ = write!(label, "total {:.0}%", last(&history.cpu) * 100.0);
            draw_label(f.buffer_mut(), inner, label.as_str(), theme.accent);
        }
        GraphKind::Ram => {
            let lines = [
                Line {
                    series: &history.ram,
                    color: theme.accent,
                },
                Line {
                    series: &history.swap,
                    color: theme.secondary,
                },
            ];
            graph::render(f.buffer_mut(), inner, &lines, 1.0);

            let mut label = SmallStr::<32>::new();
            let _ = write!(
                label,
                "RAM {:.0}%  SWAP {:.0}%",
                last(&history.ram) * 100.0,
                last(&history.swap) * 100.0
            );
            draw_label(f.buffer_mut(), inner, label.as_str(), theme.accent);
        }
        GraphKind::Net => {
            let lines = [
                Line {
                    series: &history.net_rx,
                    color: theme.accent,
                },
                Line {
                    series: &history.net_tx,
                    color: theme.secondary,
                },
            ];
            graph::render(f.buffer_mut(), inner, &lines, net_scale(history));

            let mut label = SmallStr::<48>::new();
            let _ = write!(
                label,
                "↓ {} ↑ {}",
                human_rate(last(&history.net_rx)),
                human_rate(last(&history.net_tx))
            );
            draw_label(f.buffer_mut(), inner, label.as_str(), theme.accent);
        }
        GraphKind::Gpu => {
            if app.snapshot().gpu.available {
                let lines = [Line {
                    series: &history.gpu,
                    color: theme.accent,
                }];
                graph::render(f.buffer_mut(), inner, &lines, 1.0);

                let mut label = SmallStr::<16>::new();
                let _ = write!(label, "{:.0}%", last(&history.gpu) * 100.0);
                draw_label(f.buffer_mut(), inner, label.as_str(), theme.accent);
            } else {
                draw_message(f.buffer_mut(), inner, "GPU unavailable", theme.dim);
            }
        }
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

    use crate::config::Config;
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
            },
            ..SystemSnapshot::default()
        };
        let text = render_to_string(&app(snapshot), 40, 12, GraphKind::Cpu);
        assert!(text.contains("CPU GRAPH"));
        assert!(text.contains("total 50%"));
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
        let _ = render_to_string(&app(SystemSnapshot::default()), 1, 1, GraphKind::Ram);
        let _ = render_to_string(&app(SystemSnapshot::default()), 2, 2, GraphKind::Net);
        let _ = render_to_string(&app(SystemSnapshot::default()), 3, 2, GraphKind::Gpu);
    }
}
