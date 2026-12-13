//! Full-screen spectrum rendering.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::config::NUM_BANDS;
use crate::physics::Band;
use crate::theme::Gradient;

/// Horizontal gap between two bars, in columns.
const GAP_WIDTH: u16 = 1;

/// Geometry of the mirrored spectrum: how many bars fit, how wide they are and
/// where the whole block starts so it stays centered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BarLayout {
    area: Rect,
    band_width: u16,
    /// `band_width + gap_width`, cached to avoid recomputing it per column.
    stride: u16,
    /// Right edge of `area`, cached for clipping checks.
    right: u16,
    total_bands: usize,
    num_per_side: usize,
    start_x: u16,
}

impl BarLayout {
    /// Computes the layout for `area`, or `None` when there is nothing to draw.
    fn new(area: Rect) -> Option<Self> {
        if area.width == 0 || area.height == 0 {
            return None;
        }

        let gap_width = GAP_WIDTH;
        let max_total_bands =
            (area.width.saturating_add(gap_width)) as usize / (1 + gap_width as usize);
        let num_per_side = (max_total_bands / 2).min(NUM_BANDS).max(1);
        let total_bands = num_per_side * 2;

        let total_gap = (total_bands.saturating_sub(1) as u16) * gap_width;
        let available = area.width.saturating_sub(total_gap);
        let band_width = (available as usize / total_bands).max(1) as u16;

        let total_w = (total_bands as u16 * band_width) + total_gap;
        let start_x = area.x + area.width.saturating_sub(total_w) / 2;

        Some(Self {
            area,
            band_width,
            stride: band_width + gap_width,
            right: area.x + area.width,
            total_bands,
            num_per_side,
            start_x,
        })
    }

    /// X position of column `index` (left half reversed toward the center).
    fn x_of(&self, index: usize) -> u16 {
        self.start_x + index as u16 * self.stride
    }

    /// Width actually visible for a bar starting at `x`, clipped to the area.
    fn visible_width(&self, x: u16) -> Option<u16> {
        if x >= self.right {
            return None;
        }
        Some(self.band_width.min(self.right - x))
    }

    /// Solid background block for a bar of `height` full rows.
    fn fill_rect(&self, x: u16, height: u16) -> Option<Rect> {
        if height == 0 {
            return None;
        }
        Some(Rect {
            x,
            y: self.area.y + self.area.height - height,
            width: self.visible_width(x)?,
            height,
        })
    }

    /// Single-row rect for the fractional top of a bar.
    fn fraction_rect(&self, x: u16, full_rows: u16) -> Option<Rect> {
        if full_rows >= self.area.height {
            return None;
        }
        Some(Rect {
            x,
            y: self.area.y + self.area.height - 1 - full_rows,
            width: self.visible_width(x)?,
            height: 1,
        })
    }

    /// Paints one bar: filled rows plus the partial-height glyph on top.
    fn paint(&self, buf: &mut Buffer, x: u16, value: f32, color: Color) {
        let height = value.clamp(0.0, 1.0) * self.area.height as f32;
        let full_rows = height.floor() as u16;

        if let Some(rect) = self.fill_rect(x, full_rows) {
            buf.set_style(rect, Style::default().bg(color));
        }

        let fraction = height - full_rows as f32;
        if fraction > 0.01 {
            if let Some(rect) = self.fraction_rect(x, full_rows) {
                let glyph = partial_glyph(fraction);
                for dx in 0..rect.width {
                    let cell = &mut buf[(rect.x + dx, rect.y)];
                    cell.set_symbol(glyph);
                    cell.set_fg(color);
                }
            }
        }
    }
}

/// Block glyph matching the fractional height of a bar.
fn partial_glyph(fraction: f32) -> &'static str {
    match fraction {
        v if v > 0.875 => "█",
        v if v > 0.75 => "▇",
        v if v > 0.625 => "▆",
        v if v > 0.5 => "▅",
        v if v > 0.375 => "▄",
        v if v > 0.25 => "▃",
        v if v > 0.125 => "▂",
        _ => "▁",
    }
}

/// Maps a rendered column onto the source band and its center-to-edge ratio.
fn source_band(layout: &BarLayout, column: usize) -> (usize, f32) {
    let index_in_side = if column < layout.num_per_side {
        layout.num_per_side - 1 - column
    } else {
        column - layout.num_per_side
    };
    let source = (index_in_side * (NUM_BANDS - 1) / layout.num_per_side.max(1))
        .min(NUM_BANDS - 1);
    let ratio = source as f32 / (NUM_BANDS - 1) as f32;
    (source, ratio)
}

/// Precomputes one gradient color per source band so the hot path only does a
/// table lookup instead of a `powf` per rendered column.
fn gradient_lut(gradient: &Gradient) -> [Color; NUM_BANDS] {
    std::array::from_fn(|i| gradient.at(i as f32 / (NUM_BANDS - 1) as f32))
}

/// Draws the mirrored left/right spectrum.
pub fn render(f: &mut Frame, app: &App) {
    let Some(layout) = BarLayout::new(f.area()) else {
        return;
    };

    let (left, right) = app.bands();
    let gradient = Gradient::from_radiance(&app.theme(), app.radiance());
    let colors = gradient_lut(&gradient);
    let scale = app.level_scale().max(f32::MIN_POSITIVE);
    let buf = f.buffer_mut();

    for column in 0..layout.total_bands {
        let (source, _ratio) = source_band(&layout, column);
        let levels: &[Band; NUM_BANDS] = if column < layout.num_per_side {
            left
        } else {
            right
        };
        // Relative height: the loudest bar reaches the top, the rest follow.
        let value = (levels[source].pos / scale).clamp(0.0, 1.0);
        layout.paint(buf, layout.x_of(column), value, colors[source]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: u16, height: u16) -> BarLayout {
        BarLayout::new(Rect::new(0, 0, width, height)).expect("non-empty area")
    }

    #[test]
    fn empty_area_has_no_layout() {
        assert!(BarLayout::new(Rect::new(0, 0, 0, 10)).is_none());
        assert!(BarLayout::new(Rect::new(0, 0, 10, 0)).is_none());
    }

    #[test]
    fn one_column_still_yields_a_bar() {
        let l = layout(1, 5);
        assert_eq!(l.num_per_side, 1);
        assert_eq!(l.total_bands, 2);
        assert_eq!(l.band_width, 1);
        assert_eq!(l.x_of(0), 0);
        assert_eq!(l.x_of(1), 2);
        assert_eq!(l.visible_width(0), Some(1));
        assert_eq!(l.visible_width(2), None);
    }

    #[test]
    fn narrow_terminal_centers_the_block() {
        let l = layout(4, 10);
        assert_eq!(l.num_per_side, 1);
        assert_eq!(l.total_bands, 2);
        assert_eq!(l.band_width, 1);
        assert_eq!(l.start_x, 0);
        assert_eq!(l.x_of(0), 0);
        assert_eq!(l.x_of(1), 2);
    }

    #[test]
    fn wide_terminal_caps_bands_and_centers() {
        let l = layout(300, 20);
        assert_eq!(l.num_per_side, NUM_BANDS);
        assert_eq!(l.total_bands, NUM_BANDS * 2);
        assert_eq!(l.band_width, 1);
        // 120 bars + 119 gaps = 239 columns, centered in 300.
        assert_eq!(l.start_x, 30);
        assert_eq!(l.x_of(0), 30);
        assert_eq!(l.x_of(l.total_bands - 1), 30 + 119 * 2);
    }

    #[test]
    fn band_width_grows_with_terminal_width() {
        let l = layout(400, 20);
        assert_eq!(l.num_per_side, NUM_BANDS);
        assert_eq!(l.band_width, 2);
        assert_eq!(l.start_x, 20);
        assert_eq!(l.x_of(1), 23);
    }

    #[test]
    fn source_bands_mirror_around_center() {
        let l = layout(300, 20);
        // Leftmost column is the highest left band, center-left is band 0.
        assert_eq!(source_band(&l, 0).0, 58);
        assert_eq!(source_band(&l, l.num_per_side - 1).0, 0);
        // Right half goes outward from band 0.
        assert_eq!(source_band(&l, l.num_per_side).0, 0);
        assert_eq!(source_band(&l, l.total_bands - 1).0, 58);
        // Center columns are the glow center, edges are the theme color.
        assert_eq!(source_band(&l, l.num_per_side - 1).1, 0.0);
        assert!(source_band(&l, 0).1 > 0.9);
    }

    #[test]
    fn fill_rect_sits_on_the_bottom() {
        let l = layout(10, 8);
        let rect = l.fill_rect(l.x_of(0), 3).unwrap();
        assert_eq!(rect.y, 5);
        assert_eq!(rect.height, 3);
    }

    #[test]
    fn fraction_rect_sits_above_fill() {
        let l = layout(10, 8);
        let rect = l.fraction_rect(l.x_of(0), 3).unwrap();
        assert_eq!(rect.y, 4);
        assert_eq!(rect.height, 1);
    }

    #[test]
    fn fraction_rect_skipped_when_bar_is_full() {
        let l = layout(10, 8);
        assert!(l.fraction_rect(l.x_of(0), 8).is_none());
    }

    #[test]
    fn non_zero_bands_paint_the_buffer() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut app = App::new("test".into());
        app.test_set_level(0.5);

        let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
        terminal.draw(|frame| render(frame, &app)).unwrap();

        let painted = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|cell| cell.bg != Color::Reset || cell.fg != Color::Reset)
            .count();
        assert!(painted > 0, "expected the bars to paint at least one cell");
    }

    #[test]
    fn gradient_lut_matches_gradient_at_each_band_ratio() {
        let gradient = Gradient::from_radiance(&crate::theme::THEMES[0], 0.7);
        let lut = gradient_lut(&gradient);
        for i in 0..NUM_BANDS {
            let ratio = i as f32 / (NUM_BANDS - 1) as f32;
            assert_eq!(lut[i], gradient.at(ratio), "band {i}");
        }
    }

    #[test]
    fn glyph_thresholds() {
        assert_eq!(partial_glyph(0.9), "█");
        assert_eq!(partial_glyph(0.8), "▇");
        assert_eq!(partial_glyph(0.7), "▆");
        assert_eq!(partial_glyph(0.55), "▅");
        assert_eq!(partial_glyph(0.4), "▄");
        assert_eq!(partial_glyph(0.3), "▃");
        assert_eq!(partial_glyph(0.2), "▂");
        assert_eq!(partial_glyph(0.05), "▁");
    }
}
