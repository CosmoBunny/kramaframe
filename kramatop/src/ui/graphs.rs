//! The four graph panels: networking, GPU, CPU and RAM history.
//!
//! CPU and RAM graphs are mirrored around the middle: the upper half grows
//! from the midline upward (usage) and the lower half hangs from the midline
//! downward (temperature, page cache).

use core::fmt::Write;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::history::{History, NET_FLOOR, Series};
use crate::layout::Panel;
use crate::theme::{Theme, blend};
use crate::ui::frame;
use crate::ui::graph::{self, Line, Samples};
use crate::ui::memory::human_bytes;

/// Most per-core lines drawn in the CPU graph.
const MAX_CORES: usize = 8;

/// Bytes in one gibibyte, for cached-memory axis labels.
const GIB: f32 = 1024.0 * 1024.0 * 1024.0;

/// A label stored without allocating.
type Label = SmallStr<24>;

/// Graph x-axis window. Fixed in seconds so the plot speed does not depend on
/// the sampling interval.
const WINDOW_MS: u64 = 60_000;

/// Which history a graph panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphKind {
    Net,
    Gpu,
    Cpu,
    Ram,
}

impl GraphKind {
    pub fn title(self) -> &'static str {
        match self {
            GraphKind::Net => "NET GRAPH",
            GraphKind::Gpu => "GPU GRAPH",
            GraphKind::Cpu => "CPU GRAPH",
            GraphKind::Ram => "RAM GRAPH",
        }
    }

    fn panel(self) -> Panel {
        match self {
            GraphKind::Net => Panel::Net,
            GraphKind::Gpu => Panel::Gpu,
            GraphKind::Cpu => Panel::Cpu,
            GraphKind::Ram => Panel::Ram,
        }
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme, kind: GraphKind) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let panel = kind.panel();
    let history = app.history();
    let style = app.graph_style();
    let snapshot = app.snapshot();
    let now = app.elapsed().as_millis() as u64;

    let buf = f.buffer_mut();
    let inner = frame::render(
        buf,
        area,
        kind.title(),
        app.focused_panel() == panel,
        app.focus_progress(panel),
        app.action_label(panel),
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // Graphs only change when a sample is pushed (or the panel, style or
    // theme changes). Animation frames reuse the last rendered plot.
    let key = plot_key(history, kind, inner, style, theme, now);
    let cached = history.cached_plot(key, |cached| {
        if let Some(cached) = cached {
            blit(buf, cached, inner);
            true
        } else {
            false
        }
    });
    if cached {
        return;
    }

    let local = Rect::new(0, 0, inner.width, inner.height);
    let mut scratch = Buffer::empty(local);
    render_content(
        &mut scratch,
        local,
        theme,
        kind,
        history,
        style,
        snapshot,
        now,
    );
    history.store_plot(key, scratch.clone());
    blit(buf, &scratch, inner);
}

/// Copies a locally rendered plot into the frame buffer at `at`.
fn blit(dst: &mut Buffer, src: &Buffer, at: Rect) {
    for y in 0..src.area.height {
        for x in 0..src.area.width {
            let (tx, ty) = (at.x + x, at.y + y);
            if tx < dst.area.right() && ty < dst.area.bottom() {
                dst[(tx, ty)] = src[(x, y)].clone();
            }
        }
    }
}

/// Hash of everything a rendered plot depends on. Cheap enough per frame and
/// small enough to store in the cache ring.
fn plot_key(
    history: &History,
    kind: GraphKind,
    inner: Rect,
    style: crate::config::GraphStyle,
    theme: &Theme,
    now_ms: u64,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for byte in theme.name.bytes() {
        mix(u64::from(byte));
    }
    for color in [
        theme.accent,
        theme.secondary,
        theme.dim,
        theme.muted,
        theme.background,
    ] {
        mix(color_key(color));
    }
    mix(kind as u64);
    mix(style as u64);
    mix(u64::from(inner.x));
    mix(u64::from(inner.y));
    mix(u64::from(inner.width));
    mix(u64::from(inner.height));
    mix(history.generation());
    // Re-render only when the time axis has shifted by a dot column.
    let bucket = (WINDOW_MS / (u64::from(inner.width.max(1)) * 2)).max(1);
    mix(now_ms / bucket);
    hash
}

fn color_key(color: Color) -> u64 {
    match color {
        Color::Reset => 0,
        Color::Rgb(r, g, b) => {
            1 | (u64::from(r) << 8) | (u64::from(g) << 16) | (u64::from(b) << 24)
        }
        Color::Indexed(index) => 2 | (u64::from(index) << 8),
        _ => 3,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_content(
    buf: &mut Buffer,
    inner: Rect,
    theme: &Theme,
    kind: GraphKind,
    history: &History,
    style: crate::config::GraphStyle,
    snapshot: &crate::metrics::SystemSnapshot,
    now: u64,
) {
    match kind {
        GraphKind::Cpu => {
            // Upper half: total + per-core usage. Lower half: package temp.
            let cpu_range = history.cpu_range();
            let temp_range = history.temp_range();
            let show_temp = temp_range.max > 0.0 && inner.height >= 5;

            let left_top = percent_label(cpu_range.max);
            let (right_top, right_bottom) = if show_temp {
                (celsius_label(temp_range.max), celsius_label(temp_range.min))
            } else {
                (Label::new(), Label::new())
            };
            let plot = draw_axes(
                buf,
                inner,
                [
                    left_top.as_str(),
                    "0%",
                    right_top.as_str(),
                    right_bottom.as_str(),
                ],
                theme.accent,
                theme.secondary,
                theme.dim,
            );

            let mut value = Label::new();
            let _ = write!(value, "{:.0}%", last(&history.cpu) * 100.0);
            if let Some(temp) = snapshot.cpu.temp_c {
                let _ = write!(value, " {temp:.0}°C");
            }

            // Per-thread entries: index, usage bar, temperature bar.
            let threads: Vec<(usize, f32, Option<f32>)> = history
                .cores
                .iter()
                .enumerate()
                .map(|(index, line)| (index, last(line), snapshot.cpu.temp_c))
                .collect();
            let (graph_area, thread_area, entry_width) =
                thread_layout(plot, threads.len(), value.as_str());

            let (top, bottom) = if show_temp {
                halves(graph_area)
            } else {
                (graph_area, Rect::default())
            };

            let dot_width = column_width(top, style);
            let total_columns = columns(&history.cpu, dot_width, now);
            let core_columns: Vec<Vec<f32>> = history
                .cores
                .iter()
                .take(MAX_CORES)
                .map(|core| columns(core, dot_width, now))
                .collect();
            let tints = core_tints(theme, history.cores.len());
            let mut lines = Vec::with_capacity(1 + core_columns.len());
            lines.push(line_from(&total_columns, theme.accent, theme));
            for (core_columns, tint) in core_columns.iter().zip(tints) {
                lines.push(line_from(core_columns, tint, theme));
            }
            graph::render_ranged(
                buf,
                top,
                &lines,
                cpu_range.min / 100.0,
                (cpu_range.max / 100.0).max(0.01),
                style,
                false,
            );

            if show_temp && bottom.height > 0 {
                let temp_columns = columns(&history.cpu_temp, column_width(bottom, style), now);
                let temp = [line_from(&temp_columns, theme.secondary, theme)];
                graph::render_ranged(
                    buf,
                    bottom,
                    &temp,
                    temp_range.min / 100.0,
                    (temp_range.max / 100.0).max(0.01),
                    style,
                    true,
                );
            }

            if let Some(thread_area) = thread_area {
                draw_threads(
                    buf,
                    thread_area,
                    entry_width,
                    &threads,
                    value.as_str(),
                    temp_range,
                    theme,
                );
            } else {
                draw_current(buf, inner, value.as_str(), theme);
            }
        }
        GraphKind::Ram => {
            // Upper half: used RAM. Lower half: page cache.
            let ram_range = history.ram_range();
            let cached_range = history.cached_range();
            let show_cached = inner.height >= 5;

            let left_top = percent_label(ram_range.max);
            let (right_top, right_bottom) = if show_cached {
                (gib_label(cached_range.max), gib_label(cached_range.min))
            } else {
                (Label::new(), Label::new())
            };
            let plot = draw_axes(
                buf,
                inner,
                [
                    left_top.as_str(),
                    "0%",
                    right_top.as_str(),
                    right_bottom.as_str(),
                ],
                theme.accent,
                theme.secondary,
                theme.dim,
            );

            let (top, bottom) = if show_cached {
                halves(plot)
            } else {
                (plot, Rect::default())
            };

            let ram_columns = columns(&history.ram, column_width(top, style), now);
            graph::render_ranged(
                buf,
                top,
                &[line_from(&ram_columns, theme.accent, theme)],
                ram_range.min / 100.0,
                (ram_range.max / 100.0).max(0.01),
                style,
                false,
            );
            if bottom.height > 0 {
                let total_gib = history.ram_total() as f32 / GIB;
                let (cached_min, cached_max) = if total_gib > 0.0 {
                    (
                        (cached_range.min / total_gib).clamp(0.0, 1.0),
                        (cached_range.max / total_gib).clamp(0.01, 1.0),
                    )
                } else {
                    (0.0, 1.0)
                };
                let cached_columns = columns(&history.ram_cached, column_width(bottom, style), now);
                graph::render_ranged(
                    buf,
                    bottom,
                    &[line_from(&cached_columns, theme.secondary, theme)],
                    cached_min,
                    cached_max,
                    style,
                    true,
                );
            }
            let mut value = Label::new();
            let _ = write!(
                value,
                "{:.0}% {:.0}%",
                last(&history.ram) * 100.0,
                last(&history.ram_cached) * 100.0
            );
            draw_current(buf, inner, value.as_str(), theme);
        }
        GraphKind::Net => {
            let net_range = history.net_range();
            let peak = history.net_rx.max().max(history.net_tx.max());
            let left_top = rate_label(net_range.max);
            let right_top = rate_label(peak);
            let right_bottom = rate_label(0.0);
            let plot = draw_axes(
                buf,
                inner,
                [
                    left_top.as_str(),
                    "0 B/s",
                    right_top.as_str(),
                    right_bottom.as_str(),
                ],
                theme.accent,
                theme.secondary,
                theme.dim,
            );

            // Upper half: received. Lower half: transmitted.
            let (top, bottom) = halves(plot);
            let scale = net_scale(history);
            let rx_columns = columns(&history.net_rx, column_width(top, style), now);
            graph::render_styled(
                buf,
                top,
                &[line_from(&rx_columns, theme.accent, theme)],
                scale,
                style,
                false,
            );
            if bottom.height > 0 {
                let tx_columns = columns(&history.net_tx, column_width(bottom, style), now);
                graph::render_styled(
                    buf,
                    bottom,
                    &[line_from(&tx_columns, theme.secondary, theme)],
                    scale,
                    style,
                    true,
                );
            }
            let mut value = Label::new();
            let _ = write!(
                value,
                "↓{} ↑{}",
                human_rate(last(&history.net_rx)),
                human_rate(last(&history.net_tx))
            );
            draw_current(buf, inner, value.as_str(), theme);
        }
        GraphKind::Gpu => {
            if snapshot.gpu.available {
                let gpu_range = history.gpu_range();
                let left_top = percent_label(gpu_range.max);
                let mut right_top = Label::new();
                let mut right_bottom = Label::new();
                if let Some(temp) = snapshot.gpu.temp_c {
                    let _ = write!(right_top, "{temp}℃");
                }
                if let Some(used) = snapshot.gpu.vram_used {
                    let vram = bytes_label(used);
                    let _ = write!(right_bottom, "{}", vram.as_str());
                }
                let plot = draw_axes(
                    buf,
                    inner,
                    [
                        left_top.as_str(),
                        "0%",
                        right_top.as_str(),
                        right_bottom.as_str(),
                    ],
                    theme.accent,
                    theme.secondary,
                    theme.dim,
                );

                let gpu_columns = columns(&history.gpu, column_width(plot, style), now);
                graph::render_ranged(
                    buf,
                    plot,
                    &[line_from(&gpu_columns, theme.accent, theme)],
                    gpu_range.min / 100.0,
                    (gpu_range.max / 100.0).max(0.01),
                    style,
                    false,
                );
                let mut value = Label::new();
                let _ = write!(value, "{:.0}%", last(&history.gpu) * 100.0);
                draw_current(buf, inner, value.as_str(), theme);
            } else {
                draw_message(buf, inner, "GPU unavailable", theme.dim);
            }
        }
    }
}

/// Gradient levels for the compact thread bars.
const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

fn level_glyph(value: f32) -> char {
    let level = (value.clamp(0.0, 1.0) * 7.0).round() as usize;
    LEVELS[level.min(LEVELS.len() - 1)]
}

/// Decimal digits of `value` (at least one).
fn digits(value: usize) -> usize {
    let mut value = value;
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

/// Rectangles for the CPU thread box: the remaining graph area, the box (if
/// it fits) and the width of one thread entry.
fn thread_layout(plot: Rect, count: usize, value: &str) -> (Rect, Option<Rect>, usize) {
    if count == 0 || plot.height < 4 || plot.width < 24 {
        return (plot, None, 0);
    }
    let index_width = digits(count.saturating_sub(1));
    let entry_width = index_width + 2;
    let max_rows = plot.height.saturating_sub(2) as usize;
    let rows = count.div_ceil(2).min(max_rows.max(1));
    let value_width = value.chars().count();
    let inner_width = (entry_width * 2 + 2).max(value_width + 2) as u16;
    let box_width = inner_width + 2;
    // Keep at least a few columns for the graph itself.
    if box_width + 9 > plot.width {
        return (plot, None, entry_width);
    }
    let box_rect = Rect {
        x: plot.right() - box_width,
        y: plot.y,
        width: box_width,
        height: rows as u16 + 2,
    };
    let graph = Rect {
        width: plot.width - box_width - 1,
        ..plot
    };
    (graph, Some(box_rect), entry_width)
}

/// Draws the bordered thread box: total value on the top border, two columns
/// of `index usage temp` entries inside.
fn draw_threads(
    buf: &mut Buffer,
    area: Rect,
    entry_width: usize,
    threads: &[(usize, f32, Option<f32>)],
    value: &str,
    temp_range: crate::history::Range,
    theme: &Theme,
) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    let border = Style::default().fg(theme.dim);
    let right = area.right();
    let bottom = area.bottom();
    for x in area.x..right {
        put_glyph(buf, x, area.y, '─', border);
        put_glyph(buf, x, bottom - 1, '─', border);
    }
    for y in area.y..bottom {
        put_glyph(buf, area.x, y, '│', border);
        put_glyph(buf, right - 1, y, '│', border);
    }
    put_glyph(buf, area.x, area.y, '┌', border);
    put_glyph(buf, right - 1, area.y, '┐', border);
    put_glyph(buf, area.x, bottom - 1, '└', border);
    put_glyph(buf, right - 1, bottom - 1, '┘', border);

    let title = format!(" {value} ");
    let title = clip(&title, area.width.saturating_sub(2));
    buf.set_string(area.x + 1, area.y, title, Style::default().fg(theme.accent));

    let index_width = entry_width.saturating_sub(2);
    let rows = area.height.saturating_sub(2) as usize;
    let span = (temp_range.max - temp_range.min).max(1.0);
    for (slot, (index, usage, temp)) in threads.iter().take(rows * 2).enumerate() {
        let row = (slot / 2) as u16;
        let column = (slot % 2) as u16;
        let x = area.x + 1 + column * (entry_width as u16 + 2);
        let y = area.y + 1 + row;
        let mut label = Label::new();
        let _ = write!(label, "{index:>index_width$}");
        buf.set_string(x, y, label.as_str(), Style::default().fg(theme.muted));
        put_glyph(
            buf,
            x + index_width as u16,
            y,
            level_glyph(*usage),
            Style::default().fg(theme.accent),
        );
        if let Some(temp) = temp {
            let fraction = ((temp - temp_range.min) / span).clamp(0.0, 1.0);
            put_glyph(
                buf,
                x + index_width as u16 + 1,
                y,
                level_glyph(fraction),
                Style::default().fg(theme.secondary),
            );
        }
    }
}

fn put_glyph(buf: &mut Buffer, x: u16, y: u16, glyph: char, style: Style) {
    if x < buf.area.right() && y < buf.area.bottom() {
        let cell = &mut buf[(x, y)];
        cell.set_char(glyph);
        cell.set_style(style);
    }
}

/// Splits an area into an upper and a lower half sharing the midline.
fn halves(area: Rect) -> (Rect, Rect) {
    let top_height = area.height / 2;
    (
        Rect {
            height: top_height,
            ..area
        },
        Rect {
            y: area.y + top_height,
            height: area.height - top_height,
            ..area
        },
    )
}

/// How an area is split between axis gutters and the plot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Axes {
    left: Rect,
    right: Rect,
    plot: Rect,
}

/// Reserves a left and right gutter, falling back to the whole area when
/// there is no room left for a plot.
fn layout_axes(area: Rect, left_width: u16, right_width: u16) -> Axes {
    let left = left_width.min(area.width);
    let right = right_width.min(area.width.saturating_sub(left));
    let plot_width = area.width.saturating_sub(left).saturating_sub(right);
    if area.height < 2 || plot_width == 0 {
        return Axes {
            left: Rect::default(),
            right: Rect::default(),
            plot: area,
        };
    }
    Axes {
        left: Rect {
            width: left,
            ..area
        },
        right: Rect {
            x: area.right() - right,
            width: right,
            ..area
        },
        plot: Rect {
            x: area.x + left,
            width: plot_width,
            ..area
        },
    }
}

/// Draws the four axis labels and returns the remaining plot area.
///
/// Labels are ordered left top, left bottom, right top, right bottom.
fn draw_axes(
    buf: &mut Buffer,
    area: Rect,
    labels: [&str; 4],
    left_color: Color,
    right_color: Color,
    dim: Color,
) -> Rect {
    let left_width = text_width(labels[0]).max(text_width(labels[1]));
    let right_width = text_width(labels[2]).max(text_width(labels[3]));
    let axes = layout_axes(area, left_width, right_width);

    // Labels sit on the outer edge and on the division: each mirrored graph
    // starts at the middle, not at the panel's bottom or top.
    let middle = axes.plot.height.saturating_sub(1) / 2;
    if axes.left.width > 0 && axes.left.height > 0 {
        draw_axis_text(buf, axes.left, 0, labels[0], left_color, false);
        draw_axis_text(buf, axes.left, middle, labels[1], dim, false);
    }
    if axes.right.width > 0 && axes.right.height > 0 {
        draw_axis_text(buf, axes.right, 0, labels[2], right_color, true);
        draw_axis_text(buf, axes.right, middle, labels[3], dim, true);
    }
    axes.plot
}

/// Character width of `text`, saturating at the `u16` limit.
fn text_width(text: &str) -> u16 {
    text.chars().count().min(u16::MAX as usize) as u16
}

/// Writes one axis label on `row` of `gutter`, clipped to its width.
fn draw_axis_text(
    buf: &mut Buffer,
    gutter: Rect,
    row: u16,
    text: &str,
    color: Color,
    align_right: bool,
) {
    if gutter.width == 0 || gutter.height == 0 || row >= gutter.height || text.is_empty() {
        return;
    }
    let text = clip(text, gutter.width);
    let width = text_width(text);
    let x = if align_right {
        gutter.right().saturating_sub(width)
    } else {
        gutter.x
    };
    buf.set_string(x, gutter.y + row, text, Style::default().fg(color));
}

fn sanitize(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn percent_label(value: f32) -> Label {
    let mut label = Label::new();
    let _ = write!(label, "{:.0}%", sanitize(value));
    label
}

fn celsius_label(value: f32) -> Label {
    let mut label = Label::new();
    let _ = write!(label, "{:.0}℃", sanitize(value));
    label
}

fn rate_label(value: f32) -> Label {
    let mut label = Label::new();
    let _ = write!(label, "{}", human_rate(value));
    label
}

/// Compact human byte label, reusing [`human_bytes`] and dropping its column
/// padding: `1024` -> `1.0K`.
fn bytes_label(bytes: u64) -> Label {
    let full = human_bytes(bytes);
    let mut label = Label::new();
    for part in full.split_whitespace() {
        let _ = write!(label, "{part}");
    }
    label
}

fn gib_label(gib: f32) -> Label {
    let bytes = (gib.max(0.0) as f64 * GIB as f64).min(u64::MAX as f64) as u64;
    bytes_label(bytes)
}

/// Number of dot columns a graph style samples per cell row.
fn column_width(area: Rect, style: crate::config::GraphStyle) -> usize {
    match style {
        crate::config::GraphStyle::Braille | crate::config::GraphStyle::Quadrants => {
            area.width as usize * 2
        }
        _ => area.width as usize,
    }
}

/// Folds `series` into one value per dot column over the time window.
fn columns(series: &Series, width: usize, now: u64) -> Vec<f32> {
    let mut out = vec![0.0; width];
    series.columns(width, now, WINDOW_MS, &mut out);
    out
}

/// A line drawn from precomputed time columns.
fn line_from<'a>(columns: &'a [f32], color: Color, theme: &Theme) -> Line<'a> {
    Line {
        samples: Samples::Columns(columns),
        color,
        low: theme.background,
    }
}

/// Newest sample in a series, or `0.0` before anything was recorded.
fn last(series: &Series) -> f32 {
    series.get(series.len().saturating_sub(1)).unwrap_or(0.0)
}

/// Scale for the network graph: the busiest of both directions, but never
/// below [`NET_FLOOR`] so idle jitter stays flat.
fn net_scale(history: &History) -> f32 {
    history.net_range().max.max(NET_FLOOR)
}

/// Muted colours for per-core lines, cycling between accent and secondary.
/// Entries past `count` are left dim and are ignored by the caller.
fn core_tints(theme: &Theme, count: usize) -> [Color; MAX_CORES] {
    let mut tints = [theme.dim; MAX_CORES];
    for (index, tint) in tints.iter_mut().enumerate().take(count.min(MAX_CORES)) {
        let mix = (index % 4) as f32 / 4.0;
        let base = blend(theme.accent, theme.secondary, mix);
        let shade = 0.65 + 0.1 * ((index / 2) % 3) as f32;
        *tint = blend(theme.dim, base, shade);
    }
    tints
}

/// Compact bytes-per-second label: `1024` -> `1.0 KiB/s`.
fn human_rate(bytes: f32) -> SmallStr<16> {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];

    let mut value = if bytes.is_finite() {
        bytes.max(0.0)
    } else {
        0.0
    };
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }

    let mut text = SmallStr::<16>::new();
    if unit == 0 {
        let _ = write!(text, "{value:.0} B/s");
    } else {
        let _ = write!(text, "{value:.1} {}/s", UNITS[unit]);
    }
    text
}

/// Cuts `text` to at most `width` characters without splitting a glyph.
fn clip(text: &str, width: u16) -> &str {
    match text.char_indices().nth(width as usize) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// Current values on the bottom-left row, over the graph.
fn draw_current(buf: &mut Buffer, area: Rect, text: &str, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let text = clip(text, area.width);
    buf.set_string(
        area.x,
        area.bottom() - 1,
        text,
        Style::default().fg(theme.accent),
    );
}

/// Left-aligned message on the first row of `area`, clipped to its width.
fn draw_message(buf: &mut Buffer, area: Rect, text: &str, color: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    buf.set_string(
        area.x,
        area.y,
        clip(text, area.width),
        Style::default().fg(color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::{Config, GraphStyle};
    use crate::metrics::{
        CpuSnapshot, GpuSnapshot, MemorySnapshot, Metrics, NetworkSnapshot, SystemSnapshot,
    };

    struct FixedMetrics(SystemSnapshot);

    impl Metrics for FixedMetrics {
        fn sample(&mut self) -> SystemSnapshot {
            self.0.clone()
        }
    }

    fn app(snapshot: SystemSnapshot) -> App {
        App::new(Box::new(FixedMetrics(snapshot)), Config::default())
    }

    fn render_to_string(app: &App, width: u16, height: u16, kind: GraphKind) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render(frame, app, frame.area(), &crate::theme::THEMES[0], kind))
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
    fn halves_share_the_midline() {
        let (top, bottom) = halves(Rect::new(0, 0, 10, 9));
        assert_eq!(top.height + bottom.height, 9);
        assert_eq!(top.y + top.height, bottom.y);
    }

    #[test]
    fn axes_reserve_gutters_and_leave_a_plot() {
        let axes = layout_axes(Rect::new(2, 3, 20, 6), 4, 5);
        assert_eq!(axes.left, Rect::new(2, 3, 4, 6));
        assert_eq!(axes.right, Rect::new(17, 3, 5, 6));
        assert_eq!(axes.plot, Rect::new(6, 3, 11, 6));
        assert_eq!(axes.left.width + axes.plot.width + axes.right.width, 20);
    }

    #[test]
    fn axes_fall_back_when_the_area_is_too_small() {
        let narrow = layout_axes(Rect::new(0, 0, 3, 4), 4, 5);
        assert_eq!(narrow.plot, Rect::new(0, 0, 3, 4));
        assert_eq!(narrow.left, Rect::default());
        assert_eq!(narrow.right, Rect::default());

        // One row cannot carry both a top and a bottom label.
        let flat = layout_axes(Rect::new(0, 0, 20, 1), 4, 5);
        assert_eq!(flat.plot, Rect::new(0, 0, 20, 1));
        assert_eq!(flat.left, Rect::default());
    }

    #[test]
    fn net_scale_has_a_floor_and_follows_the_peak() {
        let mut history = History::new();
        assert_eq!(net_scale(&history), NET_FLOOR);

        history.push(&SystemSnapshot {
            net: NetworkSnapshot {
                rx_rate: 2048.0,
                tx_rate: 512.0,
                ..NetworkSnapshot::default()
            },
            ..SystemSnapshot::default()
        });
        assert_eq!(net_scale(&history), 2048.0);

        history.push(&SystemSnapshot {
            net: NetworkSnapshot {
                rx_rate: 100.0,
                tx_rate: 4096.0,
                ..NetworkSnapshot::default()
            },
            ..SystemSnapshot::default()
        });
        assert_eq!(net_scale(&history), 4096.0);
    }

    #[test]
    fn core_tints_cycle_and_clamp() {
        let theme = crate::theme::THEMES[0];
        let tints = core_tints(&theme, 3);
        assert_ne!(tints[0], tints[1]);
        assert_ne!(tints[1], tints[2]);
        // Beyond the core count everything stays dim.
        assert_eq!(tints[3], theme.dim);

        // More cores than slots is clamped, not a panic.
        let many = core_tints(&theme, 100);
        assert_eq!(many.len(), MAX_CORES);
    }

    #[test]
    fn rate_formatter_uses_binary_units() {
        assert_eq!(human_rate(0.0).as_str(), "0 B/s");
        assert_eq!(human_rate(512.0).as_str(), "512 B/s");
        assert_eq!(human_rate(1024.0).as_str(), "1.0 KiB/s");
        assert_eq!(human_rate(1536.0).as_str(), "1.5 KiB/s");
        assert_eq!(human_rate(1024.0 * 1024.0).as_str(), "1.0 MiB/s");
        assert_eq!(human_rate(f32::NAN).as_str(), "0 B/s");
    }

    #[test]
    fn cpu_graph_renders_in_a_normal_area() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.2, 0.8],
                frequency_mhz: 0,
                temp_c: Some(65.0),
            },
            ..SystemSnapshot::default()
        };
        let text = render_to_string(&app(snapshot), 40, 12, GraphKind::Cpu);
        assert!(text.contains("CPU GRAPH"));
        // Current values sit on the bottom-left, not in the title.
        assert!(text.contains("50% 65°C"));
    }

    #[test]
    fn thread_box_takes_the_right_side_of_the_plot() {
        let plot = Rect::new(2, 1, 60, 20);
        let (graph, box_rect, entry_width) = thread_layout(plot, 4, "24% 68°C");
        let box_rect = box_rect.expect("box should fit");
        assert_eq!(entry_width, 3, "single-digit indices need one column");
        assert_eq!(box_rect.right(), plot.right());
        assert_eq!(box_rect.y, plot.y);
        assert_eq!(graph.right() + 1, box_rect.x);
        assert_eq!(graph.height, plot.height);
        assert!(graph.width >= 8);
    }

    #[test]
    fn thread_box_widens_for_two_and_three_digit_indices() {
        let plot = Rect::new(0, 0, 90, 40);
        assert_eq!(thread_layout(plot, 4, "v").2, 3);
        assert_eq!(thread_layout(plot, 12, "v").2, 4);
        assert_eq!(thread_layout(plot, 101, "v").2, 5);
        // Tiny plots keep the whole area for the graph.
        assert!(thread_layout(Rect::new(0, 0, 20, 6), 4, "v").1.is_none());
    }

    #[test]
    fn thread_bar_levels_use_the_gradient() {
        assert_eq!(digits(0), 1);
        assert_eq!(digits(9), 1);
        assert_eq!(digits(10), 2);
        assert_eq!(digits(999), 3);
        assert_eq!(level_glyph(0.0), '▁');
        assert_eq!(level_glyph(1.0), '█');
        assert_eq!(level_glyph(0.5), '▅');
        // Out-of-range values clamp instead of panicking.
        assert_eq!(level_glyph(4.0), '█');
        assert_eq!(level_glyph(-1.0), '▁');
    }

    #[test]
    fn plot_key_changes_as_time_advances() {
        let history = History::new();
        let area = Rect::new(0, 0, 80, 20);
        let theme = &crate::theme::THEMES[0];
        let key = |now| {
            plot_key(
                &history,
                GraphKind::Cpu,
                area,
                crate::config::GraphStyle::Braille,
                theme,
                now,
            )
        };
        assert_eq!(key(0), key(0));
        assert_ne!(key(0), key(500), "a time shift invalidates the cached plot");
    }

    #[test]
    fn each_graph_renders_axis_labels() {
        let mib = 1024 * 1024;
        let gib = 1024 * mib;
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.5],
                frequency_mhz: 0,
                temp_c: Some(60.0),
            },
            memory: MemorySnapshot {
                total: 8 * gib,
                used: 4 * gib,
                cached: 2 * gib,
                swap_total: 2 * gib,
                swap_used: gib,
            },
            net: NetworkSnapshot {
                rx_rate: 2048.0,
                tx_rate: 512.0,
                ..NetworkSnapshot::default()
            },
            gpu: GpuSnapshot {
                available: true,
                usage: Some(0.5),
                temp_c: Some(55),
                vram_used: Some(gib),
                vram_total: Some(4 * gib),
                ..GpuSnapshot::default()
            },
            ..SystemSnapshot::default()
        };
        let app = app(snapshot);

        let cpu = render_to_string(&app, 40, 14, GraphKind::Cpu);
        assert!(cpu.contains('%'), "cpu axis missing:\n{cpu}");
        assert!(cpu.contains('℃'), "temp axis missing:\n{cpu}");

        let ram = render_to_string(&app, 40, 14, GraphKind::Ram);
        assert!(ram.contains('%'), "ram axis missing:\n{ram}");
        assert!(ram.contains('G'), "cached axis missing:\n{ram}");

        let net = render_to_string(&app, 40, 14, GraphKind::Net);
        assert!(net.contains("/s"), "net axis missing:\n{net}");

        let gpu = render_to_string(&app, 40, 14, GraphKind::Gpu);
        assert!(gpu.contains('%'), "gpu axis missing:\n{gpu}");
        assert!(gpu.contains('℃'), "gpu temp axis missing:\n{gpu}");
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(SystemSnapshot::default()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                    GraphKind::Cpu,
                )
            })
            .unwrap();
    }

    #[test]
    fn tiny_area_does_not_panic() {
        // One cell leaves no inner area after the border.
        for (w, h, kind) in [
            (1, 1, GraphKind::Ram),
            (2, 2, GraphKind::Net),
            (3, 2, GraphKind::Gpu),
            (8, 4, GraphKind::Cpu),
        ] {
            let _ = render_to_string(&app(SystemSnapshot::default()), w, h, kind);
        }
    }

    #[test]
    fn every_graph_style_renders() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.5; 4],
                frequency_mhz: 0,
                temp_c: Some(60.0),
            },
            ..SystemSnapshot::default()
        };
        let mut app = app(snapshot);
        for kind in [
            GraphKind::Cpu,
            GraphKind::Ram,
            GraphKind::Net,
            GraphKind::Gpu,
        ] {
            for _ in 0..4 {
                let _ = render_to_string(&app, 40, 16, kind);
                app.handle_key(ratatui::crossterm::event::KeyCode::Char('g'));
            }
        }
        assert_eq!(app.graph_style(), GraphStyle::Braille);
    }
}
