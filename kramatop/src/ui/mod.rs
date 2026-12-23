//! Terminal layout: composes the panels and overlays.

use crate::app::App;
use crate::layout::{self, Mode, Panel};
use ratatui::Frame;

pub mod bar;
pub mod cpu;
pub mod disk;
pub mod frame;
pub mod gpu;
pub mod graph;
pub mod graphs;
pub mod help;
pub mod memory;
pub mod menu;
pub mod monitor;
pub mod net;
pub mod process;

/// Draws the active panels and overlays.
pub fn render(f: &mut Frame, app: &App) {
    let body = layout::screen(f.area()).body;

    let focused = app.focused_panel();
    for panel in Panel::ALL {
        if panel != focused {
            draw_panel(f, app, panel);
        }
    }
    draw_panel(f, app, focused);

    // The monitor floats over the process table, below the menu and help.
    if app.monitor_open() {
        monitor::render(f, app, app.panel_rect(Panel::Process), &app.theme());
    }

    // Overlays sit on top of every panel.
    let menu = app.animator().menu();
    if app.menu_open() || menu > 0.01 {
        menu::render(f, app, body, menu);
    }
    let help = app.animator().help();
    if app.show_help() || help > 0.01 {
        help::render(f, &app.theme(), f.area(), help);
    }
}

fn draw_panel(f: &mut Frame, app: &App, panel: Panel) {
    if !app.panels().is_shown(panel) {
        return;
    }
    let rect = app.panel_rect(panel);
    if rect.width < 2 || rect.height < 2 {
        return;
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
        (Panel::Disk, Some(Mode::Detail)) => disk::render(f, app, rect, &theme),
        (Panel::Disk, Some(Mode::Graph)) => {
            graphs::render(f, app, rect, &theme, graphs::GraphKind::Disk)
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::config::Config;
    use crate::metrics::{Metrics, SystemSnapshot};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;

    struct Fixed;

    impl Metrics for Fixed {
        fn sample(&mut self) -> SystemSnapshot {
            SystemSnapshot::default()
        }
    }

    #[test]
    fn render_paints_panel_chrome_and_no_footer() {
        let mut app = App::new(Box::new(Fixed), Config::default());
        app.resize(Rect::new(0, 0, 100, 30));
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("█ PROCESSES"), "missing panel chrome");
        assert!(text.contains("[X]"));
        assert!(
            !text.contains("[menu]"),
            "process footer has no menu button"
        );
        assert!(!text.contains("q quit"), "footer should be gone");
        // The bottom row is panel border, not a helper bar.
        let last: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .rev()
            .take(100)
            .map(|cell| cell.symbol())
            .collect();
        assert!(last.contains('┘'));
    }

    #[test]
    fn closing_a_panel_clears_its_old_cells() {
        let mut app = App::new(Box::new(Fixed), Config::default());
        app.resize(Rect::new(0, 0, 80, 24));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Up,
            ratatui::crossterm::event::KeyModifiers::ALT,
        ));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        terminal.draw(|f| render(f, &app)).unwrap();
        let before: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(before.contains("CPU GRAPH"));
        // Close the focused CPU graph and settle the shrink animation.
        app.handle_key(ratatui::crossterm::event::KeyCode::Char('x'));
        for _ in 0..30 {
            app.tick(Duration::from_millis(16));
        }
        terminal.draw(|f| render(f, &app)).unwrap();
        let after: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(
            !after.contains("CPU GRAPH"),
            "closed panel left stale cells"
        );
        assert!(after.contains("RAM"));
        assert!(after.contains("PROCESSES"));
    }

    #[test]
    fn zero_area_does_not_panic() {
        let mut app = App::new(Box::new(Fixed), Config::default());
        app.resize(Rect::new(0, 0, 0, 0));
        let mut terminal = Terminal::new(TestBackend::new(1, 1)).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
    }
}
