//! Terminal layout: composes the panels and overlays.

use std::time::Duration;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::App;
use crate::layout::{self, Mode, Panel};
use crate::theme::Theme;

pub mod bar;
pub mod cpu;
pub mod gpu;
pub mod graph;
pub mod graphs;
pub mod header;
pub mod help;
pub mod memory;
pub mod menu;
pub mod net;
pub mod process;

/// Draws the active panels and overlays.
pub fn render(f: &mut Frame, app: &App) {
    let screen = layout::screen(f.area());
    header::render(f, app, screen.header);
    footer(f.buffer_mut(), screen.footer, &app.theme(), app.interval());

    for panel in Panel::ALL {
        let rect = app.panel_rect(panel);
        if rect.width < 2 || rect.height < 2 {
            continue;
        }
        let theme = app.faded_theme(app.panel_alpha(panel));
        match (panel, app.panel_mode(panel)) {
            (Panel::Process, _) => process::render(f, app, rect, &theme),
            (Panel::Net, Some(Mode::Detail)) => net::render(f, app, rect, &theme),
            (Panel::Net, Some(Mode::Graph)) => {
                graphs::render(f, app, rect, &theme, graphs::GraphKind::Net)
            }
            (Panel::Gpu, Some(Mode::Detail)) => gpu::render(f, app, rect, &theme),
            (Panel::Gpu, Some(Mode::Graph)) => {
                graphs::render(f, app, rect, &theme, graphs::GraphKind::Gpu)
            }
            (Panel::Cpu, Some(Mode::Detail)) => cpu::render(f, app, rect, &theme),
            (Panel::Cpu, Some(Mode::Graph)) => {
                graphs::render(f, app, rect, &theme, graphs::GraphKind::Cpu)
            }
            (Panel::Ram, Some(Mode::Detail)) => memory::render(f, app, rect, &theme),
            (Panel::Ram, Some(Mode::Graph)) => {
                graphs::render(f, app, rect, &theme, graphs::GraphKind::Ram)
            }
            _ => {}
        }
    }

    // Overlays sit on top of every panel.
    let menu = app.animator().menu();
    if app.menu_open() || menu > 0.01 {
        menu::render(f, app, screen.body, menu);
    }
    let help = app.animator().help();
    if app.show_help() || help > 0.01 {
        help::render(f, &app.theme(), f.area(), help);
    }
}

/// Draws the one-row key-hint footer.
fn footer(buf: &mut Buffer, area: Rect, theme: &Theme, interval: Duration) {
    draw_footer(buf, area, theme, interval);
}

fn draw_footer(buf: &mut Buffer, area: Rect, theme: &Theme, interval: Duration) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if area.y >= buf.area.height || area.x >= buf.area.width {
        return;
    }

    let style = Style::default().fg(theme.dim);
    let hints = "m menu  q quit  -/+ interval  h help  t theme";

    // Right-align "<interval> · <theme>", then clip the hints to the space left.
    let mut status = crate::fmt::SmallStr::<32>::new();
    use core::fmt::Write;
    let _ = write!(status, "{}ms · {}", interval.as_millis(), theme.name);

    let status_w = status.as_str().chars().count() as u16;
    let status_x = area.right().saturating_sub(status_w);

    let hints_max = status_x.saturating_sub(area.x) as usize;
    let hints = match hints.char_indices().nth(hints_max) {
        Some((i, _)) => &hints[..i],
        None => hints,
    };
    buf.set_string(area.x, area.y, hints, style);
    if status_x > area.x {
        buf.set_string(status_x, area.y, status.as_str(), style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn row(buf: &Buffer, y: u16) -> String {
        let mut out = String::new();
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out
    }

    #[test]
    fn footer_shows_hints_interval_and_theme() {
        let mut terminal = Terminal::new(TestBackend::new(80, 1)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                draw_footer(f.buffer_mut(), area, &THEMES[0], Duration::from_millis(500))
            })
            .unwrap();
        let out = row(terminal.backend().buffer(), 0);
        assert!(out.contains("m menu"));
        assert!(out.contains("q quit"));
        assert!(out.contains("h help"));
        assert!(out.contains("500ms"));
        assert!(out.contains("Nord"));
    }

    #[test]
    fn footer_noops_on_zero_size() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 0, 0));
        draw_footer(
            &mut buf,
            Rect::new(0, 0, 0, 0),
            &THEMES[0],
            Duration::from_millis(500),
        );
    }

    #[test]
    fn footer_clips_hints_on_narrow_terminals() {
        let mut terminal = Terminal::new(TestBackend::new(24, 1)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                draw_footer(f.buffer_mut(), area, &THEMES[0], Duration::from_millis(500))
            })
            .unwrap();
        let out = row(terminal.backend().buffer(), 0);
        assert!(out.contains("500ms"));
        assert!(!out.contains("t theme"));
    }
}
