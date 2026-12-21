//! Braille history graphs painted straight into the buffer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::history::Series;

/// Blank braille cell (all dots cleared) that dot patterns are added to.
const BRAILLE_BASE: char = '\u{2800}';

/// Braille bit for each dot, indexed by column (`0` left, `1` right) then row
/// from top to bottom. The eight dots of a cell use the bits
/// `1, 2, 4, 64` (left column) and `8, 16, 32, 128` (right column).
const DOT_BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// One plotted line: a series and the colour it is drawn in.
pub struct Line<'a> {
    pub series: &'a Series,
    pub color: Color,
}

/// Draws `lines` oldest-to-newest across `area`, scaled to `max` (`0..=1`
/// values are typical, but any positive maximum works).
///
/// Each cell is a 2x4 braille dot matrix. The samples are mapped onto the
/// horizontal dot columns (max-pooled when there are more samples than columns,
/// stretched when there are fewer), scaled onto the vertical dot rows and
/// filled downwards from the line, so the graph reads as a solid area. Lines
/// are painted in order: their dots merge and the last line touching a cell
/// owns its colour.
pub fn render(buf: &mut Buffer, area: Rect, lines: &[Line<'_>], max: f32) {
    if area.width == 0 || area.height == 0 || lines.is_empty() {
        return;
    }
    let max = if max > 0.0 && max.is_finite() {
        max
    } else {
        1.0
    };
    let dot_width = area.width as usize * 2;
    let dot_height = area.height as usize * 4;

    for row in 0..area.height {
        for col in 0..area.width {
            let mut mask = 0_u8;
            let mut color = None;
            for line in lines {
                let mut line_mask = 0_u8;
                for dc in 0..2 {
                    let dot_col = col as usize * 2 + dc;
                    let filled = filled_rows(line.series, dot_col, dot_width, dot_height, max);
                    for (r, &bit) in DOT_BITS[dc].iter().enumerate() {
                        let from_bottom = dot_height - 1 - (row as usize * 4 + r);
                        if from_bottom < filled {
                            line_mask |= bit;
                        }
                    }
                }
                if line_mask != 0 {
                    mask |= line_mask;
                    color = Some(line.color);
                }
            }
            if mask == 0 {
                continue;
            }
            let Some(cell) = buf.cell_mut((area.x + col, area.y + row)) else {
                continue;
            };
            if let Some(ch) = char::from_u32(BRAILLE_BASE as u32 + mask as u32) {
                cell.set_char(ch);
            }
            if let Some(color) = color {
                cell.set_fg(color);
            }
        }
    }
}

/// Number of dot rows (counted from the bottom) covered by the sample at
/// `dot_col`, scaled by `max` and clamped to `0..=dot_height`.
fn filled_rows(
    series: &Series,
    dot_col: usize,
    dot_width: usize,
    dot_height: usize,
    max: f32,
) -> usize {
    let value = column_value(series, dot_col, dot_width) / max;
    let value = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (value * dot_height as f32).ceil() as usize
}

/// Sample value for one dot column.
///
/// With at least one sample per column, the column takes the maximum of the
/// samples mapped onto it so spikes are never dropped. With fewer samples than
/// columns, the series is stretched across the width.
fn column_value(series: &Series, dot_col: usize, dot_width: usize) -> f32 {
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

    #[test]
    fn full_scale_series_paints_braille() {
        let series = series(&[1.0, 1.0, 1.0, 1.0]);
        let lines = [Line {
            series: &series,
            color: Color::Red,
        }];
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
    fn empty_series_leaves_buffer_blank() {
        let series = Series::with_capacity(8);
        let lines = [Line {
            series: &series,
            color: Color::Red,
        }];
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
        let lines = [Line {
            series: &series,
            color: Color::Red,
        }];
        let mut buffer = buffer(2, 2);
        render(&mut buffer, Rect::new(0, 0, 0, 2), &lines, 1.0);
        render(&mut buffer, Rect::new(0, 0, 2, 0), &lines, 1.0);
        render(&mut buffer, Rect::new(0, 0, 0, 0), &lines, 1.0);

        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(buffer[(x, y)].symbol(), " ");
            }
        }
    }

    #[test]
    fn values_above_max_clamp() {
        let series = series(&[100.0, 50.0, 1.0e9]);
        let lines = [Line {
            series: &series,
            color: Color::Red,
        }];
        let mut buffer = buffer(3, 2);
        render(&mut buffer, Rect::new(0, 0, 3, 2), &lines, 1.0);

        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(buffer[(x, y)].symbol(), "\u{28ff}");
            }
        }
    }

    #[test]
    fn downsampling_keeps_a_spike() {
        // Far more samples than dot columns: the lone spike must survive the
        // max-pooling into its column.
        let mut values = [0.0; 64];
        values[37] = 1.0;
        let series = series(&values);
        let lines = [Line {
            series: &series,
            color: Color::Red,
        }];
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
