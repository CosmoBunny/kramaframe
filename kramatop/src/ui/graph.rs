//! History graphs painted straight into the buffer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::config::GraphStyle;
#[cfg(test)]
use crate::history::Series;

/// Blank braille cell (all dots cleared) that dot patterns are added to.
const BRAILLE_BASE: char = '\u{2800}';

/// Braille bit for each dot, indexed by column (`0` left, `1` right) then row
/// from top to bottom. The eight dots of a cell use the bits
/// `1, 2, 4, 64` (left column) and `8, 16, 32, 128` (right column).
const DOT_BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// Lower one-eighth blocks, indexed by level `1..=7`.
const LOWER_EIGHTHS: [char; 7] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇'];

/// Upper one-eighth blocks, indexed by level `1..=7`.
const UPPER_EIGHTHS: [char; 7] = ['▔', '🮂', '🮃', '▀', '🮄', '🮅', '🮆'];

/// Quadrant glyphs indexed by mask, with bits `TL=1, TR=2, BL=4, BR=8`.
const QUADRANTS: [char; 16] = [
    ' ', '▘', '▝', '▀', '▖', '▌', '▞', '▛', '▗', '▚', '▐', '▜', '▄', '▙', '▟', '█',
];

/// Diagonal shading families used by [`GraphStyle::Legacy`]. Each family is
/// ordered shallow, medium, steep.
const LOWER_RIGHT: [char; 3] = ['🭈', '🭆', '🭂'];
const LOWER_LEFT: [char; 3] = ['🭍', '🭑', '🬽'];
const UPPER_RIGHT: [char; 3] = ['🭣', '🭧', '🭓'];
const UPPER_LEFT: [char; 3] = ['🭞', '🭜', '🭘'];

/// Slopes below this (in height-fraction per column) count as flat.
const FLAT_SLOPE: f32 = 0.05;

/// One plotted line: a series and the colours it is drawn in.
pub enum Samples<'a> {
    /// A history series, mapped across the plot width by sample count.
    #[cfg(test)]
    Series(&'a Series),
    /// Column maxima already laid out in time, one per dot column.
    Columns(&'a [f32]),
}

pub struct Line<'a> {
    pub samples: Samples<'a>,
    /// Colour at the top edge of the fill.
    pub color: Color,
    /// Colour near the baseline.
    pub low: Color,
}

/// Draws `lines` with the requested glyph `style`. When `flipped` is set the
/// area hangs from the top edge of `area` and grows downwards (the bottom half
/// of a mirrored graph); otherwise it grows upwards from the bottom edge.
///
/// Lines are painted in order: their fills merge and the last line touching a
/// cell owns its colour. Each filled cell is coloured by blending the line's
/// [`low`](Line::low) colour at the baseline towards its
/// [`color`](Line::color) at the far edge, so the edge is brightest.
pub fn render_styled(
    buf: &mut Buffer,
    area: Rect,
    lines: &[Line<'_>],
    max: f32,
    style: GraphStyle,
    flipped: bool,
) {
    render_ranged(buf, area, lines, 0.0, max, style, flipped);
}

/// Like [`render_styled`], but values are mapped from `min..=max` instead of
/// `0..=max`, so an auto-ranged axis fills the whole plot area.
pub fn render_ranged(
    buf: &mut Buffer,
    area: Rect,
    lines: &[Line<'_>],
    min: f32,
    max: f32,
    style: GraphStyle,
    flipped: bool,
) {
    if area.width == 0 || area.height == 0 || lines.is_empty() {
        return;
    }
    let max = if max > 0.0 && max.is_finite() {
        max
    } else {
        1.0
    };
    let min = if min.is_finite() { min.min(max) } else { 0.0 };
    match style {
        GraphStyle::Braille => render_braille(buf, area, lines, min, max, flipped),
        GraphStyle::Eighths => render_levels(buf, area, lines, min, max, flipped, Levels::Eighths),
        GraphStyle::Quadrants => render_quadrants(buf, area, lines, min, max, flipped),
        GraphStyle::Legacy => render_levels(buf, area, lines, min, max, flipped, Levels::Legacy),
    }
}

/// The braille path: each cell is a 2x4 dot matrix, filled from the anchor.
fn render_braille(
    buf: &mut Buffer,
    area: Rect,
    lines: &[Line<'_>],
    min: f32,
    max: f32,
    flipped: bool,
) {
    let dot_width = area.width as usize * 2;
    let dot_height = area.height as usize * 4;

    for row in 0..area.height {
        let t = gradient_t(row, area.height, flipped);
        for col in 0..area.width {
            let mut mask = 0_u8;
            let mut color = None;
            for line in lines {
                let mut line_mask = 0_u8;
                for (dc, bits) in DOT_BITS.iter().enumerate() {
                    let dot_col = col as usize * 2 + dc;
                    let filled =
                        filled_rows(&line.samples, dot_col, dot_width, dot_height, min, max);
                    for (r, &bit) in bits.iter().enumerate() {
                        let dot_row = row as usize * 4 + r;
                        let from_anchor = if flipped {
                            dot_row
                        } else {
                            dot_height - 1 - dot_row
                        };
                        if from_anchor < filled {
                            line_mask |= bit;
                        }
                    }
                }
                if line_mask != 0 {
                    mask |= line_mask;
                    color = Some(blend(line.low, line.color, t));
                }
            }
            if mask == 0 {
                continue;
            }
            if let Some(ch) = char::from_u32(BRAILLE_BASE as u32 + mask as u32) {
                paint(buf, area, row, col, ch, color.unwrap_or(Color::Reset));
            }
        }
    }
}

/// Which single-glyph-per-cell style [`render_levels`] is drawing.
#[derive(Clone, Copy)]
enum Levels {
    Eighths,
    Legacy,
}

/// Eight vertical levels per cell, either `▁▂▃▄▅▆▇`/`█` (eighths) or diagonal
/// shading (legacy).
fn render_levels(
    buf: &mut Buffer,
    area: Rect,
    lines: &[Line<'_>],
    min: f32,
    max: f32,
    flipped: bool,
    levels: Levels,
) {
    const SUBROWS: usize = 8;
    let width = area.width as usize;
    let sub_height = area.height as usize * SUBROWS;

    for row in 0..area.height {
        let t = gradient_t(row, area.height, flipped);
        for col in 0..area.width {
            let mut level = 0_usize;
            let mut color = None;
            let mut slope = 0.0_f32;
            for line in lines {
                let fraction = column_fraction(&line.samples, col as usize, width, min, max);
                let filled = (fraction * sub_height as f32).ceil() as usize;
                let cell_level = cell_level(filled, row, area.height, SUBROWS, flipped);
                if cell_level == 0 {
                    continue;
                }
                level = level.max(cell_level);
                color = Some(blend(line.low, line.color, t));
                let prev = column_fraction(
                    &line.samples,
                    col.saturating_sub(1) as usize,
                    width,
                    min,
                    max,
                );
                let next = column_fraction(
                    &line.samples,
                    (col as usize + 1).min(width - 1),
                    width,
                    min,
                    max,
                );
                slope = next - prev;
            }
            let Some(color) = color else {
                continue;
            };
            let symbol = match levels {
                Levels::Eighths => eighth_glyph(level, flipped),
                Levels::Legacy => legacy_glyph(level, slope, flipped),
            };
            paint(buf, area, row, col, symbol, color);
        }
    }
}

/// Quadrant path: each cell is a 2x2 subcell matrix sampled from two dot
/// columns, mapped onto the block quadrant glyphs.
fn render_quadrants(
    buf: &mut Buffer,
    area: Rect,
    lines: &[Line<'_>],
    min: f32,
    max: f32,
    flipped: bool,
) {
    let sub_width = area.width as usize * 2;
    let sub_height = area.height as usize * 2;

    for row in 0..area.height {
        let t = gradient_t(row, area.height, flipped);
        for col in 0..area.width {
            let mut mask = 0_u8;
            let mut color = None;
            for line in lines {
                let mut line_mask = 0_u8;
                for dc in 0..2 {
                    let sub_col = col as usize * 2 + dc;
                    let fraction = column_fraction(&line.samples, sub_col, sub_width, min, max);
                    let filled = (fraction * sub_height as f32).ceil() as usize;
                    let (top, bottom) = if flipped {
                        (row as usize * 2, row as usize * 2 + 1)
                    } else {
                        let base = (area.height as usize - 1 - row as usize) * 2;
                        (base + 1, base)
                    };
                    let top_filled = top < filled;
                    let bottom_filled = bottom < filled;
                    if dc == 0 {
                        if top_filled {
                            line_mask |= 1; // top-left
                        }
                        if bottom_filled {
                            line_mask |= 4; // bottom-left
                        }
                    } else {
                        if top_filled {
                            line_mask |= 2; // top-right
                        }
                        if bottom_filled {
                            line_mask |= 8; // bottom-right
                        }
                    }
                }
                if line_mask != 0 {
                    mask |= line_mask;
                    color = Some(blend(line.low, line.color, t));
                }
            }
            let Some(color) = color else {
                continue;
            };
            paint(buf, area, row, col, QUADRANTS[mask as usize], color);
        }
    }
}

/// Gradient position for a cell: `0` at the anchor (baseline) and `1` at the
/// far edge. Upright anchors at the bottom row, flipped at the top row.
fn gradient_t(row: u16, height: u16, flipped: bool) -> f32 {
    if height == 0 {
        return 0.0;
    }
    let step = if flipped {
        row as f32 + 1.0
    } else {
        (height - row) as f32
    };
    (step / height as f32).clamp(0.0, 1.0)
}

/// Blends `a` towards `b` by `t`. Non-RGB pairs fall back to `b`.
fn blend(a: Color, b: Color, t: f32) -> Color {
    let (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) = (a, b) else {
        return b;
    };
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |from: u8, to: u8| {
        (from as f32 + (to as f32 - from as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::Rgb(mix(ar, br), mix(ag, bg), mix(ab, bb))
}

/// Writes one cell, ignoring coordinates outside the buffer.
fn paint(buf: &mut Buffer, area: Rect, row: u16, col: u16, symbol: char, color: Color) {
    let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) else {
        return;
    };
    cell.set_char(symbol);
    cell.set_fg(color);
}

/// Number of subrows of one cell filled by the sample at `sub_col`, counted
/// from the anchor.
fn cell_level(filled: usize, row: u16, height: u16, subrows: usize, flipped: bool) -> usize {
    let start = if flipped {
        row as usize * subrows
    } else {
        (height as usize - 1 - row as usize) * subrows
    };
    filled.saturating_sub(start).min(subrows)
}

/// Glyph for a partially or fully filled eighths cell.
fn eighth_glyph(level: usize, flipped: bool) -> char {
    if level >= 8 {
        return '█';
    }
    let level = level.clamp(1, 7);
    if flipped {
        UPPER_EIGHTHS[level - 1]
    } else {
        LOWER_EIGHTHS[level - 1]
    }
}

/// Glyph for a partially or fully filled legacy cell.
///
/// Flat columns use the lower eighth block (upper when flipped). Otherwise the
/// slope between the previous and next column picks a diagonal family:
///
/// | direction | upright      | flipped      |
/// |-----------|--------------|--------------|
/// | rising    | lower-right  | upper-left   |
/// | falling   | lower-left   | upper-right  |
///
/// The magnitude of the slope picks the variant: shallow, medium, steep.
fn legacy_glyph(level: usize, slope: f32, flipped: bool) -> char {
    if level >= 8 {
        return '█';
    }
    let level = level.clamp(1, 7);
    let magnitude = slope.abs();
    if magnitude < FLAT_SLOPE {
        return if flipped {
            UPPER_EIGHTHS[level - 1]
        } else {
            LOWER_EIGHTHS[level - 1]
        };
    }
    let variant = if magnitude < 0.25 {
        0
    } else if magnitude < 0.6 {
        1
    } else {
        2
    };
    let family = match (flipped, slope > 0.0) {
        (false, true) => LOWER_RIGHT,
        (false, false) => LOWER_LEFT,
        (true, true) => UPPER_LEFT,
        (true, false) => UPPER_RIGHT,
    };
    family[variant]
}

/// Number of dot rows (counted from the anchor) covered by the sample at
/// `dot_col`, scaled by `max` and clamped to `0..=dot_height`.
fn filled_rows(
    samples: &Samples<'_>,
    dot_col: usize,
    dot_width: usize,
    dot_height: usize,
    min: f32,
    max: f32,
) -> usize {
    let value = column_fraction(samples, dot_col, dot_width, min, max);
    (value * dot_height as f32).ceil() as usize
}

/// Normalized (`0..=1`) sample value for one column, with NaNs treated as 0.
fn column_fraction(samples: &Samples<'_>, col: usize, width: usize, min: f32, max: f32) -> f32 {
    let raw = column_value(samples, col, width);
    let value = if max > min {
        (raw - min) / (max - min)
    } else if max > 0.0 {
        raw / max
    } else {
        0.0
    };
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Sample value for one dot column.
///
/// With at least one sample per column, the column takes the maximum of the
/// samples mapped onto it so spikes are never dropped. With fewer samples than
/// columns, the series is stretched across the width.
fn column_value(samples: &Samples<'_>, dot_col: usize, _dot_width: usize) -> f32 {
    match samples {
        Samples::Columns(columns) => {
            if columns.is_empty() {
                return 0.0;
            }
            columns[dot_col.min(columns.len() - 1)]
        }
        #[cfg(test)]
        Samples::Series(series) => column_value_from_series(series, dot_col, _dot_width),
    }
}

/// Sample-count mapping kept for the renderer's unit tests.
#[cfg(test)]
fn column_value_from_series(series: &Series, dot_col: usize, dot_width: usize) -> f32 {
    let samples = series.len();
    if samples == 0 || dot_width == 0 {
        return 0.0;
    }
    if samples < dot_width {
        if dot_width == 1 {
            return series.at_fraction(1.0);
        }
        return series.at_fraction(dot_col as f32 / (dot_width - 1) as f32);
    }
    let start = dot_col * samples / dot_width;
    let end = (((dot_col + 1) * samples / dot_width).max(start + 1)).min(samples);
    (start..end)
        .filter_map(|index| series.get(index))
        .fold(0.0_f32, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Braille convenience used by the tests.
    fn render(buf: &mut Buffer, area: Rect, lines: &[Line<'_>], max: f32) {
        render_styled(buf, area, lines, max, GraphStyle::Braille, false);
    }

    fn series(values: &[f32]) -> Series {
        let mut series = Series::with_capacity(values.len().max(1));
        for &value in values {
            series.push(value);
        }
        series
    }

    fn buffer(width: u16, height: u16) -> Buffer {
        Buffer::empty(Rect::new(0, 0, width, height))
    }

    fn is_braille(symbol: &str) -> bool {
        symbol
            .chars()
            .next()
            .is_some_and(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch))
    }

    fn line(series: &Series, color: Color) -> Line<'_> {
        Line {
            samples: Samples::Series(series),
            color,
            low: Color::Reset,
        }
    }

    fn gradient_line(series: &Series) -> Line<'_> {
        Line {
            samples: Samples::Series(series),
            color: Color::Rgb(255, 255, 255),
            low: Color::Rgb(0, 0, 0),
        }
    }

    fn is_blank(cell: &ratatui::buffer::Cell) -> bool {
        cell.symbol() == " "
    }

    #[test]
    fn precomputed_columns_are_read_directly() {
        let columns = [0.0, 0.25, 0.5, 1.0];
        let samples = Samples::Columns(&columns);
        assert_eq!(column_value(&samples, 0, 4), 0.0);
        assert_eq!(column_value(&samples, 2, 4), 0.5);
        // Out-of-range dot columns clamp to the newest value.
        assert_eq!(column_value(&samples, 99, 4), 1.0);
    }

    #[test]
    fn ranged_rendering_maps_both_bounds() {
        let series = series(&[7.5, 7.5, 7.5, 7.5]);
        let lines = [line(&series, Color::Red)];
        let area = Rect::new(0, 0, 4, 4);
        let mut zero_based = buffer(4, 4);
        render_styled(
            &mut zero_based,
            area,
            &lines,
            10.0,
            GraphStyle::Eighths,
            false,
        );
        let mut ranged = buffer(4, 4);
        render_ranged(
            &mut ranged,
            area,
            &lines,
            5.0,
            10.0,
            GraphStyle::Eighths,
            false,
        );

        let filled = |buf: &Buffer| {
            (0..4)
                .flat_map(|y| (0..4).map(move |x| (x, y)))
                .filter(|(x, y)| !is_blank(&buf[(*x, *y)]))
                .count()
        };
        // 7.5 is 75% of 0..10 but only 50% of 5..10.
        assert!(filled(&ranged) < filled(&zero_based));
        assert!(filled(&ranged) > 0);
    }

    #[test]
    fn full_scale_series_paints_braille() {
        let series = series(&[1.0, 1.0, 1.0, 1.0]);
        let lines = [line(&series, Color::Red)];
        let mut buffer = buffer(4, 2);
        render(&mut buffer, Rect::new(0, 0, 4, 2), &lines, 1.0);

        for y in 0..2 {
            for x in 0..4 {
                let cell = &buffer[(x, y)];
                assert!(is_braille(cell.symbol()), "cell ({x}, {y}) is not braille");
                assert_ne!(cell.symbol(), "\u{2800}");
                assert_eq!(cell.fg, Color::Red);
            }
        }
    }

    #[test]
    fn every_style_paints_a_full_scale_series() {
        let series = series(&[1.0; 8]);
        for style in [
            GraphStyle::Braille,
            GraphStyle::Eighths,
            GraphStyle::Quadrants,
            GraphStyle::Legacy,
        ] {
            let lines = [line(&series, Color::Red)];
            let mut buffer = buffer(4, 2);
            render_styled(
                &mut buffer,
                Rect::new(0, 0, 4, 2),
                &lines,
                1.0,
                style,
                false,
            );
            for y in 0..2 {
                for x in 0..4 {
                    let cell = &buffer[(x, y)];
                    assert!(!is_blank(cell), "{} cell ({x}, {y}) is blank", style.name());
                    assert_eq!(cell.fg, Color::Red);
                }
            }
        }
    }

    #[test]
    fn flipped_draws_from_the_top() {
        // A low value fills only the first cell row when flipped.
        let series = series(&[0.1; 8]);
        let lines = [line(&series, Color::Red)];
        let mut buffer = buffer(4, 4);
        render_styled(
            &mut buffer,
            Rect::new(0, 0, 4, 4),
            &lines,
            1.0,
            GraphStyle::Eighths,
            true,
        );

        assert!(!is_blank(&buffer[(0, 0)]), "top cell should be painted");
        assert!(is_blank(&buffer[(0, 3)]), "bottom cell should be blank");
    }

    #[test]
    fn gradient_shifts_from_the_baseline_to_the_edge() {
        let series = series(&[1.0; 4]);
        let lines = [gradient_line(&series)];
        let mut buffer = buffer(4, 4);
        render_styled(
            &mut buffer,
            Rect::new(0, 0, 4, 4),
            &lines,
            1.0,
            GraphStyle::Eighths,
            false,
        );

        let bottom = buffer[(0, 3)].fg;
        let top = buffer[(0, 0)].fg;
        assert_ne!(bottom, top, "gradient should vary with height");
        assert_eq!(top, Color::Rgb(255, 255, 255));
    }

    #[test]
    fn empty_series_leaves_buffer_blank() {
        let series = Series::with_capacity(8);
        let lines = [line(&series, Color::Red)];
        let mut buffer = buffer(3, 2);
        render(&mut buffer, Rect::new(0, 0, 3, 2), &lines, 1.0);

        for y in 0..2 {
            for x in 0..3 {
                let cell = &buffer[(x, y)];
                assert_eq!(cell.symbol(), " ");
                assert_eq!(cell.fg, Color::Reset);
            }
        }
    }

    #[test]
    fn zero_size_area_is_a_noop() {
        let series = series(&[1.0, 1.0]);
        let lines = [line(&series, Color::Red)];
        let mut buffer = buffer(2, 2);
        render(&mut buffer, Rect::new(0, 0, 0, 2), &lines, 1.0);
        render(&mut buffer, Rect::new(0, 0, 2, 0), &lines, 1.0);
        render(&mut buffer, Rect::new(0, 0, 0, 0), &lines, 1.0);
        render_styled(
            &mut buffer,
            Rect::new(0, 0, 0, 0),
            &lines,
            1.0,
            GraphStyle::Quadrants,
            true,
        );

        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(buffer[(x, y)].symbol(), " ");
            }
        }
    }

    #[test]
    fn values_above_max_clamp() {
        let high_series = series(&[100.0, 50.0, 1.0e9]);
        let high_lines = [line(&high_series, Color::Red)];
        let mut high_buffer = buffer(3, 2);
        render(&mut high_buffer, Rect::new(0, 0, 3, 2), &high_lines, 1.0);

        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(high_buffer[(x, y)].symbol(), "\u{28ff}");
            }
        }

        // A non-positive maximum is treated as 1.0, and NaN samples as 0.
        let nan_series = series(&[f32::NAN, 2.0]);
        let nan_lines = [line(&nan_series, Color::Red)];
        let mut nan_buffer = buffer(2, 2);
        render_styled(
            &mut nan_buffer,
            Rect::new(0, 0, 2, 2),
            &nan_lines,
            0.0,
            GraphStyle::Eighths,
            false,
        );
        assert_eq!(nan_buffer[(1, 0)].symbol(), "█");
    }

    #[test]
    fn downsampling_keeps_a_spike() {
        // Far more samples than dot columns: the lone spike must survive the
        // max-pooling into its column.
        let mut values = [0.0; 64];
        values[37] = 1.0;
        let series = series(&values);
        let lines = [line(&series, Color::Red)];
        let mut buffer = buffer(2, 1);
        render(&mut buffer, Rect::new(0, 0, 2, 1), &lines, 1.0);

        let painted = (0..2)
            .filter(|&x| {
                let symbol = buffer[(x, 0)].symbol();
                is_braille(symbol) && symbol != "\u{2800}"
            })
            .count();
        assert_eq!(painted, 1);
    }
}
