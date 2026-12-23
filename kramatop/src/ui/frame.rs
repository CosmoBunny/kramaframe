//! Panel chrome: bordered boxes with a focus marker, title, close button and
//! a contextual action button.
//!
//! ```text
//! █ Title ──────────────[X]─┐
//! │                         │
//! └─────────────────[action]┘
//! ```

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::theme::Theme;

/// Width of the `[X]` close button.
const CLOSE_WIDTH: u16 = 3;

/// Border colour shared by the frame and any dividers or joins that tee into
/// it, so focus highlights the whole outline uniformly.
pub fn border_color(theme: &Theme, focused: bool, focus: f32) -> Color {
    if focused || focus > 0.01 {
        theme.accent
    } else {
        theme.dim
    }
}

/// Title marker frames: the focus bar fills while focused and drains while
/// another panel takes focus.
const FOCUS_STEPS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Draws the panel frame over `rect`, clearing everything inside it first.
/// Returns the inner content area (empty when the panel is too small).
pub fn render(
    buf: &mut Buffer,
    rect: Rect,
    title: &str,
    focused: bool,
    focus: f32,
    actions: &[&str],
    theme: &Theme,
) -> Rect {
    render_full(buf, rect, title, focused, focus, None, actions, theme)
}

/// Like [`render`], with an optional bracketed footer label on the left of
/// the bottom border and any number of action buttons on its right.
#[allow(clippy::too_many_arguments)]
pub fn render_full(
    buf: &mut Buffer,
    rect: Rect,
    title: &str,
    focused: bool,
    focus: f32,
    footer: Option<&str>,
    actions: &[&str],
    theme: &Theme,
) -> Rect {
    let rect = rect.intersection(buf.area);
    if rect.width == 0 || rect.height == 0 {
        return Rect::default();
    }

    // Wipe the whole footprint so content from a previous frame or an
    // overlapping panel can never bleed through.
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            buf[(x, y)].reset();
        }
    }

    // Highlight stays on until the closing animation has drained.
    let highlighted = focused || focus > 0.01;
    let border_color = border_color(theme, focused, focus);
    let border = Style::default().fg(border_color);

    let right = rect.right();
    let bottom = rect.bottom();
    let close = close_rect(rect).filter(|_| rect.height >= 2);
    let buttons = if rect.height >= 2 {
        action_rects(rect, actions)
    } else {
        Vec::new()
    };

    // Top border with title and close button.
    let top_end = match close {
        Some(close) => close.x,
        None => right.saturating_sub(1),
    };
    if rect.width >= 2 {
        for x in (rect.x + 1)..top_end {
            put(buf, x, rect.y, "─", border);
        }
    }
    let marker = if highlighted {
        let step = (focus.clamp(0.0, 1.0) * (FOCUS_STEPS.len() - 1) as f32).round() as usize;
        FOCUS_STEPS[step.min(FOCUS_STEPS.len() - 1)].to_string()
    } else {
        "┌".to_string()
    };
    put(
        buf,
        rect.x,
        rect.y,
        &marker,
        Style::default().fg(border_color),
    );
    put(buf, right - 1, rect.y, "┐", border);

    // Title starts one cell in from the marker and is clipped before the
    // close button, leaving a gap before it when there is room.
    let title_x = rect.x.saturating_add(2);
    let title_end = match close {
        Some(close) => close.x.saturating_sub(1),
        None => right.saturating_sub(1),
    };
    if title_x < title_end && !title.is_empty() {
        // Reserve the last cell before the close button for the single gap
        // that separates the title from the border dashes.
        let max = title_end.saturating_sub(title_x).saturating_sub(1);
        let clipped = clip(title, max as usize);
        let count = clipped.chars().count();
        // The title is revealed left to right by the eased focus progress,
        // highlighted (inverted) behind the revealed part, and drains back
        // right to left when focus leaves.
        let revealed = (count as f32 * focus.clamp(0.0, 1.0)).round() as usize;
        let highlight = Style::default().fg(theme.background).bg(theme.accent);
        // The space between the marker and the title is part of the fill, so
        // there is no unpainted gap after the marker.
        let space = if revealed > 0 { highlight } else { border };
        put_char(buf, rect.x + 1, rect.y, ' ', space);
        for (index, ch) in clipped.chars().enumerate() {
            let style = if index < revealed {
                highlight
            } else {
                Style::default().fg(theme.muted)
            };
            put_char(buf, title_x + index as u16, rect.y, ch, style);
        }
        if count > 0 {
            // One-cell gap after the word, covered by the focus background
            // once the whole title has been revealed.
            let gap = if revealed >= count { highlight } else { border };
            put_char(buf, title_x + count as u16, rect.y, ' ', gap);
        }
    }

    if let Some(close) = close {
        put(buf, close.x, close.y, "[", border);
        put(
            buf,
            close.x + 1,
            close.y,
            "X",
            Style::default().fg(if highlighted {
                theme.accent
            } else {
                theme.muted
            }),
        );
        put(buf, close.x + 2, close.y, "]", border);
        // The little dash between [X] and the corner.
        put(buf, right - 2, rect.y, "─", border);
    }

    // Side borders and bottom border.
    if rect.height >= 2 {
        for y in (rect.y + 1)..bottom.saturating_sub(1) {
            put(buf, rect.x, y, "│", border);
            if rect.width >= 2 {
                put(buf, right - 1, y, "│", border);
            }
        }
    }

    let buttons_start = buttons
        .first()
        .map(|(_, button)| button.x)
        .unwrap_or(right.saturating_sub(1));
    put(buf, rect.x, bottom.saturating_sub(1), "└", border);
    for x in (rect.x + 1)..buttons_start {
        put(buf, x, bottom.saturating_sub(1), "─", border);
    }
    put(buf, right - 1, bottom.saturating_sub(1), "┘", border);

    // Footer label on the left of the bottom border: `└[model]────`.
    if let Some(label) = footer
        && !label.is_empty()
        && rect.width >= 4
    {
        let x = rect.x + 1;
        let available = buttons_start.saturating_sub(x);
        if available > 0 {
            let text = format!("[{label}]");
            let clipped = clip(&text, available as usize);
            for (index, ch) in clipped.chars().enumerate() {
                let style = if ch == '[' || ch == ']' {
                    border
                } else {
                    Style::default().fg(theme.muted)
                };
                put_char(buf, x + index as u16, bottom.saturating_sub(1), ch, style);
            }
        }
    }

    // One `─` between neighbouring action buttons.
    for pair in buttons.windows(2) {
        let (_, left) = pair[0];
        let (_, right_button) = pair[1];
        let _ = left;
        put(
            buf,
            right_button.x.saturating_sub(1),
            bottom.saturating_sub(1),
            "─",
            border,
        );
    }

    for (index, button) in &buttons {
        let Some(label) = actions.get(*index) else {
            continue;
        };
        let text = format!("[{label}]");
        let last = text.chars().count().saturating_sub(1);
        for (index, ch) in text.chars().enumerate() {
            // The first letter is the keyboard shortcut, so it stands out.
            let style = if index == 0 || index == last {
                Style::default().fg(border_color)
            } else if index == 1 {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            };
            put_char(buf, button.x + index as u16, button.y, ch, style);
        }
    }

    if rect.width < 3 || rect.height < 3 {
        return Rect::default();
    }
    Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width - 2,
        height: rect.height - 2,
    }
}

/// Hit area of the `[X]` close button, when it is drawn.
pub fn close_rect(rect: Rect) -> Option<Rect> {
    if rect.width < 9 || rect.height < 2 {
        return None;
    }
    Some(Rect {
        x: rect.right() - 5,
        y: rect.y,
        width: CLOSE_WIDTH,
        height: 1,
    })
}

/// Hit areas of the bottom-border action buttons, laid out from the right
/// with one `─` separator between neighbours.
pub fn action_rects(rect: Rect, actions: &[&str]) -> Vec<(usize, Rect)> {
    let mut out = Vec::new();
    if rect.height < 2 {
        return out;
    }
    let mut right = rect.right().saturating_sub(1);
    for (index, label) in actions.iter().enumerate().rev() {
        let width = label.chars().count() as u16 + 2;
        let Some(x) = right.checked_sub(width) else {
            break;
        };
        if x < rect.x.saturating_add(3) {
            break;
        }
        out.push((
            index,
            Rect {
                x,
                y: rect.bottom() - 1,
                width,
                height: 1,
            },
        ));
        right = x.saturating_sub(1);
    }
    out.reverse();
    out
}

/// Hit area of a single `[label]` action button, when it is drawn.
#[cfg(test)]
pub fn action_rect(rect: Rect, label: &str) -> Option<Rect> {
    action_rects(rect, &[label]).first().map(|(_, rect)| *rect)
}

/// Writes one character without building a temporary string.
fn put_char(buf: &mut Buffer, x: u16, y: u16, ch: char, style: Style) {
    if x < buf.area.right() && y < buf.area.bottom() {
        let cell = &mut buf[(x, y)];
        cell.set_char(ch);
        cell.set_style(style);
    }
}

/// Writes one single-width glyph, clipped to the buffer.
fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style) {
    if x >= buf.area.right() || y >= buf.area.bottom() {
        return;
    }
    buf.set_string(x, y, text, style);
}

/// Cuts `text` to at most `width` display characters.
fn clip(text: &str, width: usize) -> &str {
    match text.char_indices().nth(width) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;

    fn paint(rect: Rect, focused: bool, focus: f32, actions: &[&str]) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, 30, 8));
        // Paint junk first to prove the frame clears its footprint.
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                buf[(x, y)].set_symbol("x");
            }
        }
        render(&mut buf, rect, "Title", focused, focus, actions, &THEMES[0]);
        buf
    }

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn draws_title_close_and_action() {
        let buf = paint(Rect::new(0, 0, 30, 6), true, 1.0, &["graph"]);
        let top = row(&buf, 0);
        assert!(top.starts_with("█ Title ─"), "{top}");
        assert!(top.ends_with("[X]─┐"), "{top}");
        let accent = THEMES[0].accent;
        assert_eq!(buf[(7, 0)].symbol(), " ", "single gap after the title");
        assert_eq!(buf[(7, 0)].bg, accent, "gap covered by the focus fill");
        let bottom = row(&buf, 5);
        assert!(bottom.starts_with('└'), "{bottom}");
        assert!(bottom.ends_with("[graph]┘"), "{bottom}");
        assert!(row(&buf, 1).starts_with('│'));
    }

    #[test]
    fn focus_reveals_the_title_left_to_right() {
        let accent = THEMES[0].accent;
        // "Title" starts at x = 2. Half of five characters rounds to three.
        let half = paint(Rect::new(0, 0, 30, 6), true, 0.5, &[]);
        for x in 2..=4 {
            assert_eq!(half[(x, 0)].bg, accent, "x = {x} should be revealed");
        }
        assert_ne!(half[(5, 0)].bg, accent, "the tail is still hidden");

        let full = paint(Rect::new(0, 0, 30, 6), true, 1.0, &[]);
        assert_eq!(full[(5, 0)].bg, accent);
        assert_eq!(full[(2, 0)].fg, THEMES[0].background);
        assert_eq!(full[(7, 0)].symbol(), " ");
        assert_eq!(full[(7, 0)].bg, accent);

        let none = paint(Rect::new(0, 0, 30, 6), false, 0.0, &[]);
        assert_ne!(none[(2, 0)].bg, accent);
    }

    #[test]
    fn action_button_highlights_its_shortcut_letter() {
        let rect = Rect::new(0, 0, 30, 6);
        let buf = paint(rect, false, 0.0, &["graph"]);
        let button = action_rect(rect, "graph").unwrap();
        // "[graph]": the bracket is border-colored, `g` is the accent hint,
        // and the rest is muted.
        assert_eq!(buf[(button.x + 1, button.y)].fg, THEMES[0].accent);
        assert!(
            buf[(button.x + 1, button.y)]
                .modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(buf[(button.x + 2, button.y)].fg, THEMES[0].muted);
    }

    #[test]
    fn focus_fill_includes_the_space_after_the_marker() {
        let accent = THEMES[0].accent;
        let buf = paint(Rect::new(0, 0, 30, 6), true, 1.0, &[]);
        assert_eq!(buf[(1, 0)].bg, accent, "space after the marker is filled");
        assert_eq!(buf[(1, 0)].fg, THEMES[0].background);
        // Fully unfocused: the space stays plain.
        let buf = paint(Rect::new(0, 0, 30, 6), false, 0.0, &[]);
        assert_ne!(buf[(1, 0)].bg, accent);
    }

    #[test]
    fn unfocused_uses_plain_corner() {
        let buf = paint(Rect::new(0, 0, 20, 4), false, 0.0, &[]);
        assert!(row(&buf, 0).starts_with("┌ Title"));
        assert!(row(&buf, 3).starts_with("└"));
        assert!(!row(&buf, 0).contains('█'));
    }

    #[test]
    fn narrow_panel_omits_buttons() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 7, 3));
        let inner = render(
            &mut buf,
            Rect::new(0, 0, 7, 3),
            "Title",
            true,
            1.0,
            &["graph"],
            &THEMES[0],
        );
        let row0 = row(&buf, 0);
        assert!(!row0.contains("Title"));
        assert!(!row0.contains('X'));
        assert_eq!(inner, Rect::new(1, 1, 5, 1));
        assert!(close_rect(Rect::new(0, 0, 7, 3)).is_none());
        assert!(action_rect(Rect::new(0, 0, 7, 3), "graph").is_none());
    }

    #[test]
    fn focus_bar_fills_and_drains() {
        for (progress, glyph) in [(0.07, '▁'), (3.0 / 7.0, '▄'), (1.0, '█')] {
            let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
            render(
                &mut buf,
                Rect::new(0, 0, 20, 4),
                "Title",
                progress > 0.0,
                progress,
                &[],
                &THEMES[0],
            );
            assert_eq!(buf[(0, 0)].symbol(), glyph.to_string());
        }
        // A fully unfocused panel keeps its plain corner.
        let buf = paint(Rect::new(0, 0, 20, 4), false, 0.0, &[]);
        assert_eq!(buf[(0, 0)].symbol(), "┌");
    }

    #[test]
    fn clears_outside_and_inside_footprint() {
        let buf = paint(Rect::new(2, 1, 12, 4), false, 0.0, &[]);
        // Outside the rect the junk remains.
        assert_eq!(buf[(0, 0)].symbol(), "x");
        // Inside is cleared to spaces except the border.
        assert_eq!(buf[(3, 2)].symbol(), " ");
    }

    #[test]
    fn tiny_areas_do_not_panic() {
        for (w, h) in [(0, 0), (1, 1), (2, 2), (5, 3), (10, 1)] {
            let mut buf = Buffer::empty(Rect::new(0, 0, 20, 8));
            render(
                &mut buf,
                Rect::new(0, 0, w, h),
                "T",
                true,
                1.0,
                &["action"],
                &THEMES[0],
            );
        }
    }
}
