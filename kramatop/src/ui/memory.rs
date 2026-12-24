//! RAM panel: physical memory and swap pie charts with a hardware detail block.

use core::fmt::{self, Write as _};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::layout::Panel;
use crate::theme::Theme;
use crate::ui::frame;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

/// Binary unit suffixes, from bytes to gibibytes.
const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];

/// Preferred width and height of one pie ring.
const RING_WIDTH: u16 = 22;
const RING_HEIGHT: u16 = 8;

/// Semantic, widely separated hues so used/available/cached never read as
/// variations of the same pastel color.
const COLOR_USED: Color = Color::Rgb(239, 94, 100);
const COLOR_AVAIL: Color = Color::Rgb(72, 209, 155);
const COLOR_CACHE: Color = Color::Rgb(151, 117, 235);

/// Rows in the hardware detail block (DRAM, Freq, Size, Usage, Swap).
const DETAIL_ROWS: u16 = 5;

/// Writes a byte count with binary units: `1024` -> `1.0     K`.
pub(crate) fn write_human_bytes<W: fmt::Write>(out: &mut W, bytes: u64) -> fmt::Result {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    // Fixed-width value/unit columns: `43.4    K`, `222.4   M`.
    write!(out, "{value:<6.1}{:>3}", UNITS[unit])
}

/// Compact byte count for dense tables: `1024` -> `1.0 K`, keeping the unit
/// right next to the value so the row reads as one number.
pub fn human_bytes_compact(bytes: u64) -> String {
    let full = human_bytes(bytes);
    let mut parts = full.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(value), Some(unit)) => format!("{value} {unit}"),
        _ => full,
    }
}

/// Formats a byte count with binary units: `1024` -> `1.0     K`.
pub(crate) fn human_bytes(bytes: u64) -> String {
    let mut out = String::new();
    let _ = write_human_bytes(&mut out, bytes);
    out
}

/// Short unit-suffixed size with no space: `7.7G`, `12G`, `512M`.
fn compact_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 10.0 {
        format!("{value:.0}{}", UNITS[unit])
    } else {
        format!("{value:.1}{}", UNITS[unit])
    }
}

/// Splits `width` cells across `weights` with the largest remainder, without
/// reserving a minimum cell for tiny shares.
fn allocate(width: usize, weights: &[f32]) -> Vec<usize> {
    let mut cells = vec![0usize; weights.len()];
    let total: f32 = weights.iter().map(|weight| weight.max(0.0)).sum();
    if width == 0 || weights.is_empty() || total <= 0.0 {
        return cells;
    }
    let exact: Vec<f32> = weights
        .iter()
        .map(|weight| weight.max(0.0) / total * width as f32)
        .collect();
    let mut used = 0;
    for (cell, value) in cells.iter_mut().zip(&exact) {
        *cell = value.floor() as usize;
        used += *cell;
    }
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|a, b| {
        let fa = exact[*a] - exact[*a].floor();
        let fb = exact[*b] - exact[*b].floor();
        fb.total_cmp(&fa)
    });
    for index in order.into_iter().take(width.saturating_sub(used)) {
        cells[index] += 1;
    }
    cells
}

/// Clockwise angle (0 at the top) and radius with cell aspect folded in.
fn ring_key(cell: (u16, u16), cx: f32, cy: f32) -> (f32, f32) {
    let dx = f32::from(cell.0) - cx;
    let dy = (f32::from(cell.1) - cy) * 2.0;
    (
        dx.atan2(-dy).rem_euclid(std::f32::consts::TAU),
        dx.hypot(dy),
    )
}

struct Slice {
    weight: f32,
    color: Color,
    legend: SmallStr<24>,
}

/// Paints one pie ring as solid background regions and writes the caption and
/// colour-coded legend into its hole.
fn draw_pie(buf: &mut Buffer, area: Rect, caption: &str, slices: &[Slice], theme: &Theme) {
    let height = area.height.min(RING_HEIGHT);
    if area.width < 8 || height < 4 {
        return;
    }
    let width = area.width;
    let (thick_x, thick_y) = if width >= 10 && height >= 6 {
        (2u16, 1u16)
    } else {
        (1u16, 1u16)
    };
    let mut ring: Vec<(u16, u16)> = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let hole = x >= thick_x
                && x < width.saturating_sub(thick_x)
                && y >= thick_y
                && y < height.saturating_sub(thick_y);
            if !hole {
                ring.push((x, y));
            }
        }
    }
    let cx = (f32::from(width) - 1.0) / 2.0;
    let cy = (f32::from(height) - 1.0) / 2.0;
    ring.sort_by(|a, b| {
        let (aa, ar) = ring_key(*a, cx, cy);
        let (ba, br) = ring_key(*b, cx, cy);
        aa.total_cmp(&ba).then(ar.total_cmp(&br))
    });

    let weights: Vec<f32> = slices.iter().map(|slice| slice.weight).collect();
    let cells = allocate(ring.len(), &weights);
    let mut slot = 0;
    for (index, count) in cells.iter().enumerate() {
        for _ in 0..*count {
            if let Some((x, y)) = ring.get(slot) {
                let cell = &mut buf[(area.x + x, area.y + y)];
                cell.set_symbol(" ");
                cell.set_style(Style::default().bg(slices[index].color));
            }
            slot += 1;
        }
    }
    // Never leave an unfilled hole-ring segment (for example no swap).
    while slot < ring.len() {
        if let Some((x, y)) = ring.get(slot) {
            let cell = &mut buf[(area.x + x, area.y + y)];
            cell.set_symbol(" ");
            cell.set_style(Style::default().bg(theme.dim));
        }
        slot += 1;
    }

    let hole = Rect {
        x: area.x + thick_x,
        y: area.y + thick_y,
        width: width.saturating_sub(thick_x * 2),
        height: height.saturating_sub(thick_y * 2),
    };
    if hole.width < 4 || hole.height == 0 {
        return;
    }
    buf.set_stringn(
        hole.x,
        hole.y,
        caption,
        hole.width as usize,
        Style::default().fg(theme.muted),
    );
    for (index, slice) in slices.iter().enumerate() {
        let y = hole.y + 1 + index as u16;
        if y >= hole.bottom() {
            break;
        }
        buf.set_stringn(hole.x, y, "■", 1, Style::default().fg(slice.color));
        if hole.width > 2 {
            buf.set_stringn(
                hole.x + 2,
                y,
                slice.legend.as_str(),
                (hole.width - 2) as usize,
                Style::default().fg(theme.text),
            );
        }
    }
}

/// Places the physical-memory and swap rings with three equal gaps.
fn ring_rects(inner: Rect, ring_w: u16, ring_h: u16) -> Option<(Rect, Rect)> {
    if inner.width < ring_w * 2 + 3 {
        return None;
    }
    let extra = inner.width - ring_w * 2;
    let base = extra / 3;
    let rem = extra % 3;
    let left_gap = base + u16::from(rem >= 1);
    let mid_gap = base + u16::from(rem >= 2);
    let x1 = inner.x + left_gap;
    let x2 = x1 + ring_w + mid_gap;
    Some((
        Rect::new(x1, inner.y, ring_w, ring_h),
        Rect::new(x2, inner.y, ring_w, ring_h),
    ))
}

fn small(text: &str) -> SmallStr<24> {
    let mut out = SmallStr::<24>::new();
    let _ = write!(out, "{text}");
    out
}

fn legend_line(prefix: &str, bytes: u64) -> SmallStr<24> {
    let mut out = SmallStr::<24>::new();
    let _ = write!(out, "{prefix} {}", compact_size(bytes));
    out
}

fn draw_details(
    buf: &mut Buffer,
    area: Rect,
    memory: &crate::metrics::MemorySnapshot,
    values: &crate::bars::BarValues,
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let used_pct = values.ram.clamp(0.0, 1.0) * 100.0;
    let swap_pct = values.swap.clamp(0.0, 1.0) * 100.0;
    let freq = if memory.dram_freq_mhz > 0 {
        format!("{}Mhz", memory.dram_freq_mhz)
    } else {
        "—".to_string()
    };
    let usage = format!("{} ({:.0}%)", compact_size(memory.used), used_pct);
    let swap = format!(
        "{}/{} ({:.0}%)",
        compact_size(memory.swap_used),
        compact_size(memory.swap_total),
        swap_pct
    );
    let lines = [
        ("DRAM:", memory.dram.label().to_string()),
        ("Freq:", freq),
        ("Size:", compact_size(memory.total)),
        ("Usage:", usage),
        ("Swap:", swap),
    ];
    for (index, (label, value)) in lines.iter().enumerate() {
        let y = area.y + index as u16;
        if y >= area.bottom() {
            break;
        }
        let mut head = SmallStr::<16>::new();
        let _ = write!(head, "{label:<12}");
        buf.set_stringn(
            area.x,
            y,
            head.as_str(),
            area.width as usize,
            Style::default().fg(theme.muted),
        );
        let head_w = head.as_str().chars().count() as u16;
        if head_w < area.width {
            buf.set_stringn(
                area.x + head_w,
                y,
                value,
                (area.width - head_w) as usize,
                Style::default().fg(theme.text),
            );
        }
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let memory = app.snapshot().memory;
    let values = app.displayed();
    let buf = f.buffer_mut();

    let inner = frame::render(
        buf,
        area,
        "RAM",
        app.focused_panel() == Panel::Ram,
        app.focus_progress(Panel::Ram),
        &[],
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // Rings take up to 8 rows, then a one-row gap and five detail rows.
    let ring_h = RING_HEIGHT.min(inner.height.saturating_sub(1 + DETAIL_ROWS));
    let ring_w = RING_WIDTH.min((inner.width.saturating_sub(3)) / 2);
    let show_rings = ring_h >= 4 && ring_w >= 8;
    let mut detail_y = inner.y;

    if show_rings {
        if let Some((ram_rect, swap_rect)) = ring_rects(inner, ring_w, ring_h) {
            let used = values.ram.clamp(0.0, 1.0);
            let cached = values.cached.clamp(0.0, 1.0);
            let available = (1.0 - used).max(0.0);
            let cached_bytes = memory.cached.min(memory.total);
            let avail_bytes = memory.total.saturating_sub(memory.used);
            let ram_slices = [
                Slice {
                    weight: used,
                    color: COLOR_USED,
                    legend: legend_line("Used", memory.used),
                },
                Slice {
                    weight: available,
                    color: COLOR_AVAIL,
                    legend: legend_line("Avail", avail_bytes),
                },
                Slice {
                    weight: cached,
                    color: COLOR_CACHE,
                    legend: legend_line("Cache", cached_bytes),
                },
            ];
            draw_pie(buf, ram_rect, "MEMORY", &ram_slices, theme);

            let swap_used = values.swap.clamp(0.0, 1.0);
            let swap_slices = if memory.swap_total == 0 {
                vec![Slice {
                    weight: 1.0,
                    color: theme.dim,
                    legend: small("No swap"),
                }]
            } else {
                vec![
                    Slice {
                        weight: swap_used,
                        color: COLOR_USED,
                        legend: legend_line("Used", memory.swap_used),
                    },
                    Slice {
                        weight: (1.0 - swap_used).max(0.0),
                        color: COLOR_AVAIL,
                        legend: legend_line(
                            "Avail",
                            memory.swap_total.saturating_sub(memory.swap_used),
                        ),
                    },
                ]
            };
            draw_pie(buf, swap_rect, "SWAP", &swap_slices, theme);
        }
        detail_y = inner.y + ring_h + 1;
    }

    let detail_area = Rect {
        y: detail_y,
        height: inner.bottom().saturating_sub(detail_y),
        ..inner
    };
    draw_details(buf, detail_area, &memory, values, theme);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::Config;
    use crate::metrics::{DramType, MemorySnapshot, Metrics, SystemSnapshot};

    struct FixedMemory(MemorySnapshot);

    impl Metrics for FixedMemory {
        fn sample(&mut self) -> SystemSnapshot {
            SystemSnapshot {
                memory: self.0,
                ..SystemSnapshot::default()
            }
        }
    }

    fn app(memory: MemorySnapshot) -> App {
        App::new(Box::new(FixedMemory(memory)), Config::default())
    }

    fn render_to_string(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render(frame, app, frame.area(), &crate::theme::THEMES[0]))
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
    fn byte_formatter_uses_binary_units() {
        assert_eq!(human_bytes(0), "0.0     B");
        assert_eq!(human_bytes(512), "512.0   B");
        assert_eq!(human_bytes(1024), "1.0     K");
        assert_eq!(human_bytes(1536), "1.5     K");
        assert_eq!(human_bytes(1024 * 1024), "1.0     M");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0     G");
    }

    #[test]
    fn empty_snapshot_renders_pies_and_detail_labels() {
        let text = render_to_string(&app(MemorySnapshot::default()), 60, 18);
        assert!(text.contains("RAM"));
        assert!(text.contains("MEMORY"));
        assert!(text.contains("SWAP"));
        assert!(text.contains("DRAM:"));
        assert!(text.contains("Freq:"));
        assert!(text.contains("Size:"));
        assert!(text.contains("Usage:"));
        assert!(text.contains("Swap:"));
    }

    #[test]
    fn populated_snapshot_shows_pie_and_readable_details() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let memory = MemorySnapshot {
            total: 8 * GIB,
            used: 6 * GIB,
            cached: GIB,
            swap_total: 12 * GIB,
            swap_used: 3 * GIB,
            dram: DramType::Ddr3,
            dram_freq_mhz: 1333,
        };
        let text = render_to_string(&app(memory), 60, 18);
        assert!(text.contains("DDR3"), "{text}");
        assert!(text.contains("1333Mhz"), "{text}");
        assert!(text.contains("8.0G"), "{text}");
        assert!(text.contains("6.0G (75%)"), "{text}");
        assert!(text.contains("3.0G/12G (25%)"), "{text}");
    }

    #[test]
    fn pie_regions_are_solid_backgrounds() {
        let theme = &crate::theme::THEMES[0];
        let slices = [
            Slice {
                weight: 0.5,
                color: COLOR_USED,
                legend: small("Used"),
            },
            Slice {
                weight: 0.3,
                color: COLOR_AVAIL,
                legend: small("Avail"),
            },
            Slice {
                weight: 0.2,
                color: COLOR_CACHE,
                legend: small("Cache"),
            },
        ];
        let mut buf = Buffer::empty(Rect::new(0, 0, 22, 8));
        draw_pie(&mut buf, Rect::new(0, 0, 22, 8), "MEMORY", &slices, theme);
        let mut seen = std::collections::BTreeSet::new();
        for y in 0..8 {
            for x in 0..22 {
                let hole = (2..20).contains(&x) && (1..7).contains(&y);
                if hole {
                    continue;
                }
                assert_eq!(buf[(x, y)].symbol(), " ", "ring carries no glyph");
                let bg = buf[(x, y)].bg;
                assert!(
                    bg == COLOR_USED || bg == COLOR_AVAIL || bg == COLOR_CACHE,
                    "ring cell ({x},{y}) has {bg:?}"
                );
                seen.insert(format!("{bg:?}"));
            }
        }
        assert_eq!(seen.len(), 3, "used, available and cached regions");
    }

    #[test]
    fn no_swap_draws_a_placeholder_ring() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let memory = MemorySnapshot {
            total: 8 * GIB,
            used: 2 * GIB,
            ..MemorySnapshot::default()
        };
        let text = render_to_string(&app(memory), 60, 18);
        assert!(text.contains("No swap"), "{text}");
        assert!(text.contains("0B/0B (0%)"), "{text}");
    }

    #[test]
    fn tiny_areas_render_without_panic() {
        let app = app(MemorySnapshot::default());
        for (w, h) in [(1, 1), (2, 2), (5, 3), (20, 1), (40, 8)] {
            let _ = render_to_string(&app, w, h);
        }
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(MemorySnapshot::default()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }
}
