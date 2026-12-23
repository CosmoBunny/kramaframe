//! The `m` menu: every panel and its mode, with the current selections.

use core::fmt::Write;
use std::time::Duration;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Clear, Widget};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::layout::{FPS_MENU, GRAPH_STYLE_MENU, MENU_ENTRIES, Panel, PanelSet, REFRESH_MENU};
use crate::theme::{Theme, blend};

/// Fully-open menu size; the animation grows toward it.
const TARGET_WIDTH: u16 = 40;
/// Border + seven entries + a gap + the two footer rows + border.
const TARGET_HEIGHT: u16 = MENU_ENTRIES as u16 + 5;

/// Key hints, one per footer row so they fit the narrow box.
const HINTS: &str = " ↑↓ select  ←→ value  enter toggle";

/// Marker for a panel row: filled when shown, empty when hidden.
fn marker(panels: &PanelSet, index: usize) -> char {
    let Some(panel) = Panel::from_menu(index) else {
        return ' ';
    };
    if panels.is_shown(panel) { '●' } else { '○' }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, progress: f32) {
    draw(
        f.buffer_mut(),
        area,
        progress,
        app.panels(),
        app.menu_index(),
        app.interval(),
        app.frame_rate(),
        &app.theme(),
        app.graph_style().name(),
    );
}

/// Draws the menu at `progress` (0 hidden, 1 open): it fades in from the theme
/// background and grows from a single row to its full height. Everything is
/// written straight into the buffer with stack-backed strings.
#[allow(clippy::too_many_arguments)]
fn draw(
    buf: &mut Buffer,
    area: Rect,
    progress: f32,
    panels: &PanelSet,
    selected: usize,
    interval: Duration,
    fps: u32,
    theme: &Theme,
    graph_style: &str,
) {
    let progress = progress.clamp(0.0, 1.0);
    if progress <= 0.01 || area.width < 8 || area.height == 0 {
        return;
    }

    let width = TARGET_WIDTH.min(area.width);
    let height = lerp(1, TARGET_HEIGHT.min(area.height), progress);
    // Clamp to the buffer: the caller's area may poke past its edge.
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
    .intersection(buf.area);
    if rect.width < 2 || rect.height == 0 {
        return;
    }

    let faded = |color| blend(theme.background, color, progress);

    Clear.render(rect, buf);
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(faded(theme.accent)))
        .title(Span::styled(
            " MENU  m ",
            Style::default().fg(faded(theme.secondary)),
        ))
        .render(rect, buf);

    // Inner area, one cell in from the border.
    let inner = Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // Keep the last three rows for the gap and footer when they fit.
    let entry_rows = inner.height.saturating_sub(3).min(MENU_ENTRIES as u16);
    let accent = faded(theme.accent);
    let selected_style = Style::default().fg(theme.background).bg(accent);
    for index in 0..entry_rows as usize {
        let y = inner.y + index as u16;

        // Fill the whole row first so the selection reads as a block.
        if index == selected {
            buf.set_style(Rect::new(inner.x, y, inner.width, 1), selected_style);
        }

        let mut row: SmallStr<48> = SmallStr::new();
        if index == GRAPH_STYLE_MENU {
            let _ = write!(row, " ● {}  Graph style: {graph_style} (G)", index + 1);
        } else if index == REFRESH_MENU {
            let _ = write!(
                row,
                " ● {}  Refresh: {}ms (-/+)",
                index + 1,
                interval.as_millis()
            );
        } else if index == FPS_MENU {
            let _ = write!(row, " ● {}  FPS: {fps}", index + 1);
        } else if let Some(panel) = Panel::from_menu(index) {
            let mode = match panels.mode(panel) {
                Some(crate::layout::Mode::Detail) => " · detail",
                Some(crate::layout::Mode::Graph) => " · graph",
                None => "",
            };
            let _ = write!(
                row,
                " {marker} {number}  {label}{mode}",
                marker = marker(panels, index),
                number = index + 1,
                label = panel.label(),
            );
        }
        let style = if index == selected {
            selected_style
        } else {
            Style::default().fg(faded(theme.muted))
        };
        buf.set_stringn(inner.x, y, row.as_str(), inner.width as usize, style);
    }

    if inner.height < 3 {
        return;
    }

    // Two dim footer rows: key hints, then interval and theme.
    buf.set_stringn(
        inner.x,
        inner.bottom() - 2,
        HINTS,
        inner.width as usize,
        Style::default().fg(faded(theme.muted)),
    );
    let mut status: SmallStr<48> = SmallStr::new();
    let _ = write!(
        status,
        " -/+ {}ms · {}fps · {} · g:{}",
        interval.as_millis(),
        fps,
        theme.name,
        graph_style
    );
    buf.set_stringn(
        inner.x,
        inner.bottom() - 1,
        status.as_str(),
        inner.width as usize,
        Style::default().fg(faded(theme.secondary)),
    );
}

/// Rounded integer interpolation between two extents.
fn lerp(from: u16, to: u16, t: f32) -> u16 {
    (from as f32 + (to as f32 - from as f32) * t).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn draw_menu(terminal: &mut Terminal<TestBackend>, area: Rect, progress: f32) {
        terminal
            .draw(|f| {
                draw(
                    f.buffer_mut(),
                    area,
                    progress,
                    &PanelSet::default(),
                    0,
                    Duration::from_millis(500),
                    60,
                    &THEMES[0],
                    "braille",
                )
            })
            .unwrap();
    }

    fn screen_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn marker_reflects_panel_state() {
        let mut set = PanelSet::default();
        // CPU is the first row and is shown by default.
        assert_eq!(marker(&set, 0), '●');
        // Networking is hidden.
        assert_eq!(marker(&set, 3), '○');
        // The style row has no panel marker.
        assert_eq!(marker(&set, MENU_ENTRIES - 1), ' ');
        // Out-of-range entries have no marker.
        assert_eq!(marker(&set, MENU_ENTRIES), ' ');

        set.toggle(Panel::Cpu, crate::layout::Mode::Graph);
        assert_eq!(marker(&set, 0), '○', "hidden after toggling off");
        set.toggle(Panel::Cpu, crate::layout::Mode::Graph);
        assert_eq!(marker(&set, 0), '●', "shown again");
    }

    #[test]
    fn tiny_and_zero_areas_do_not_panic() {
        let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 7, 10),
            Rect::new(0, 0, 40, 0),
            Rect::new(0, 0, 2, 2),
            // Entirely outside the buffer.
            Rect::new(80, 40, 10, 10),
        ] {
            draw_menu(&mut terminal, area, 1.0);
        }
    }

    #[test]
    fn zero_size_backend_does_not_panic() {
        let mut terminal = Terminal::new(TestBackend::new(0, 0)).unwrap();
        draw_menu(&mut terminal, Rect::new(0, 0, 0, 0), 1.0);
    }

    #[test]
    fn open_menu_shows_entries_and_footer() {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        draw_menu(&mut terminal, Rect::new(0, 0, 60, 20), 1.0);
        let text = screen_text(&terminal);
        assert!(text.contains("MENU"));
        assert!(text.contains("CPU"));
        assert!(text.contains("Process"));
        assert!(text.contains("RAM"));
        assert!(text.contains("Graph style: braille"));
        assert!(text.contains("Refresh: 500ms"));
        assert!(text.contains("FPS: 60"));
        assert!(text.contains("select"));
        assert!(text.contains("value"));
        assert!(text.contains("60fps"));
        assert!(text.contains("Nord"));
        assert!(text.contains("g:braille"));
    }

    #[test]
    fn selected_row_uses_the_accent_as_background() {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        draw_menu(&mut terminal, Rect::new(0, 0, 60, 20), 1.0);
        let buf = terminal.backend().buffer();
        let theme = &THEMES[0];
        let y = (20 - TARGET_HEIGHT) / 2 + 1;
        let x = (60 - TARGET_WIDTH) / 2 + 1;
        let cell = &buf[(x, y)];
        assert_eq!(cell.bg, theme.accent);
        assert_eq!(cell.fg, theme.background);
    }

    #[test]
    fn partial_progress_still_draws() {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        draw_menu(&mut terminal, Rect::new(0, 0, 60, 20), 0.5);
        let painted = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|cell| cell.symbol() != " ")
            .count();
        assert!(painted > 0);
    }
}
