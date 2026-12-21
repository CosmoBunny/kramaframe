//! Shared block bars used by the CPU and memory panels.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

use crate::bars;
use crate::theme::Theme;

/// Paints a smooth block bar using eighth-block glyphs:
/// `█▉▊▋▌▍▎▏` for the filled part and spaces for the rest.
///
/// `value` is clamped to `0..=1`; a width of zero or a position outside
/// `buf` is a no-op, and a bar crossing the buffer edge is clipped.
pub fn draw_bar(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    value: f32,
    filled: Color,
    empty: Color,
) {
    let area = buf.area;
    if width == 0 || x < area.x || x >= area.right() || y < area.y || y >= area.bottom() {
        return;
    }

    let width = width.min(area.right() - x);
    let steps = bars::bar_steps(value, width);
    const GLYPHS: [&str; 9] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
    for i in 0..width {
        let part = (steps as i32 - i as i32 * 8).clamp(0, 8) as usize;
        let cell = &mut buf[(x + i, y)];
        cell.set_symbol(GLYPHS[part]);
        cell.set_fg(if part > 0 { filled } else { empty });
    }
}

/// Load band used for bar and percentage colors: 0 accent, 1 secondary
/// (60% up to 85%), 2 red (above 85%).
pub fn level_index(value: f32) -> u8 {
    let value = bars::sanitize(value);
    if value > 0.85 {
        2
    } else if value >= 0.6 {
        1
    } else {
        0
    }
}

/// Color for a load level: accent below 60%, secondary up to 85%, then red.
pub fn level_color(value: f32, theme: &Theme) -> Color {
    match level_index(value) {
        2 => Color::Red,
        1 => theme.secondary,
        _ => theme.accent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::THEMES;
    use ratatui::layout::Rect;

    fn row(buf: &Buffer, y: u16) -> String {
        let mut out = String::new();
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out
    }

    #[test]
    fn full_bar_fills_every_cell() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 0, 0, 4, 1.0, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "████");
        assert!(buf[(0, 0)].fg == Color::Red);
    }

    #[test]
    fn empty_bar_leaves_every_cell_empty() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 0, 0, 4, 0.0, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "    ");
        assert!(buf[(3, 0)].fg == Color::Blue);
    }

    #[test]
    fn partial_bar_uses_eighth_block_glyphs() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 0, 0, 4, 0.125, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "▌   ");
        draw_bar(&mut buf, 0, 0, 4, 0.09, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "▍   ");
    }

    #[test]
    fn partial_bar_rounds_the_filled_width() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 0, 0, 4, 0.5, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "██  ");
    }

    #[test]
    fn value_is_clamped_and_nan_is_empty() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 0, 0, 4, 2.0, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "████");

        draw_bar(&mut buf, 0, 0, 4, f32::NAN, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "    ");
    }

    #[test]
    fn zero_width_draws_nothing() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 0, 0, 0, 1.0, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "    ");
    }

    #[test]
    fn out_of_bounds_is_clipped_without_panic() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
        draw_bar(&mut buf, 3, 0, 10, 1.0, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "   █");

        draw_bar(&mut buf, 10, 0, 4, 1.0, Color::Red, Color::Blue);
        draw_bar(&mut buf, 0, 5, 4, 1.0, Color::Red, Color::Blue);
        assert_eq!(row(&buf, 0), "   █");

        let mut offset = Buffer::empty(Rect::new(2, 2, 2, 1));
        draw_bar(&mut offset, 1, 2, 2, 1.0, Color::Red, Color::Blue);
        assert_eq!(offset[(2, 2)].symbol(), " ");
    }

    #[test]
    fn level_colors_follow_thresholds() {
        let theme = THEMES[0];
        assert_eq!(level_color(0.2, &theme), theme.accent);
        assert_eq!(level_color(0.6, &theme), theme.secondary);
        assert_eq!(level_color(0.85, &theme), theme.secondary);
        assert_eq!(level_color(0.95, &theme), Color::Red);
        assert_eq!(level_color(f32::NAN, &theme), theme.accent);
    }
}
