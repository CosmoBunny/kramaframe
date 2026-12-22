//! Fading, resizing help overlay driven by the kramaframe animator.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders, Clear};

use crate::theme::{Theme, blend};

/// Fully-open panel size; the animation grows toward it.
const TARGET_WIDTH: u16 = 48;

/// Key hints, padded so the description column lines up.
const KEYS: [(&str, &str); 26] = [
    ("m               ", "menu / close overlay"),
    ("0               ", "process table"),
    ("1 / 5           ", "networking / graph"),
    ("2 / 6           ", "gpu / graph"),
    ("3 / 7           ", "cpu / graph"),
    ("4 / 8           ", "ram / graph"),
    ("9               ", "graph style (menu)"),
    ("- / +           ", "refresh interval"),
    ("g               ", "focused action"),
    ("G               ", "graph style"),
    ("f               ", "CPU graph usage / freq"),
    ("t               ", "theme"),
    ("q               ", "quit"),
    ("alt+arrows      ", "focus panel"),
    ("alt+o           ", "rotate split"),
    ("shift+arrows    ", "move panel border"),
    ("shift+alt+arrows ", "swap with neighbour"),
    ("x / enter       ", "close / action"),
    ("r               ", "reset layout"),
    ("mouse           ", "drag edge resize, body swap"),
    ("alt+f           ", "search processes"),
    ("left/right      ", "move search cursor"),
    ("P/N/C/M/S       ", "sort process column"),
    ("space           ", "mark process row"),
    ("up/down, j/k    ", "move process cursor"),
    ("shift+m         ", "close overlay (esc)"),
];

const TARGET_HEIGHT: u16 = KEYS.len() as u16 + 3;

/// Draws the help panel at `progress` (0 hidden, 1 open): it fades in from the
/// theme background and grows from a single row to its full size.
pub fn render(f: &mut Frame, theme: &Theme, area: Rect, progress: f32) {
    let progress = progress.clamp(0.0, 1.0);
    if progress <= 0.01 || area.width < 4 || area.height < 2 {
        return;
    }

    let width = lerp(8.min(area.width), TARGET_WIDTH.min(area.width), progress);
    let height = lerp(1, TARGET_HEIGHT.min(area.height), progress);
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };

    let faded = |color| blend(theme.background, color, progress);

    f.render_widget(Clear, rect);
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(faded(theme.accent)))
            .title(" Keys "),
        rect,
    );

    // Inner area, one cell in from the border.
    let inner = Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    };
    let buf = f.buffer_mut();
    for (row, (key, text)) in KEYS.iter().enumerate() {
        let y = inner.y + row as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let (x, _) = buf.set_stringn(
            inner.x,
            y,
            key,
            inner.width as usize,
            Style::default().fg(faded(theme.secondary)),
        );
        let used = x.saturating_sub(inner.x) as usize;
        buf.set_stringn(
            x,
            y,
            text,
            (inner.width as usize).saturating_sub(used),
            Style::default().fg(faded(theme.muted)),
        );
    }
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

    #[test]
    fn lerp_hits_both_ends() {
        assert_eq!(lerp(1, 9, 0.0), 1);
        assert_eq!(lerp(1, 9, 1.0), 9);
        assert_eq!(lerp(1, 9, 0.5), 5);
    }

    #[test]
    fn hidden_progress_draws_nothing() {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal
            .draw(|f| render(f, &THEMES[0], f.area(), 0.0))
            .unwrap();
        let painted = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|cell| cell.symbol() != " ")
            .count();
        assert_eq!(painted, 0);
    }

    #[test]
    fn open_progress_draws_the_panel() {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal
            .draw(|f| render(f, &THEMES[0], f.area(), 1.0))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("quit"));
        assert!(text.contains("networking / graph"));
        assert!(text.contains("focus panel"));
        assert!(text.contains("move panel border"));
        assert!(text.contains("swap with neighbour"));
    }
}
