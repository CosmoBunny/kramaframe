//! The graph panels: networking, GPU, CPU, RAM and disk history.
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

/// Smallest plot width left beside the CPU thread box.
const MIN_GRAPH_WIDTH: u16 = 8;

/// Bytes in one gibibyte, for cached-memory axis labels.
const GIB: f32 = 1024.0 * 1024.0 * 1024.0;

/// A label stored without allocating.
type Label = SmallStr<24>;

/// Which history a graph panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphKind {
    Net,
    Gpu,
    Cpu,
    Ram,
    Disk,
}

impl GraphKind {
    pub fn title(self) -> &'static str {
        match self {
            GraphKind::Net => "NET GRAPH",
            GraphKind::Gpu => "GPU GRAPH",
            GraphKind::Cpu => "CPU GRAPH",
            GraphKind::Ram => "RAM GRAPH",
            GraphKind::Disk => "DISK GRAPH",
        }
    }

    fn panel(self) -> Panel {
        match self {
            GraphKind::Net => Panel::Net,
            GraphKind::Gpu => Panel::Gpu,
            GraphKind::Cpu => Panel::Cpu,
            GraphKind::Ram => Panel::Ram,
            GraphKind::Disk => Panel::Disk,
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
    let freq_view = app.cpu_freq_view();
    let focused = app.focused_panel() == panel;
    let focus = app.focus_progress(panel);

    let buf = f.buffer_mut();
    let footer = match kind {
        GraphKind::Cpu => cpu_footer(snapshot),
        GraphKind::Disk => disk_footer(snapshot),
        _ => None,
    };
    let inner = if kind == GraphKind::Disk {
        let actions = ["detail"];
        frame::render_full(
            buf,
            area,
            kind.title(),
            focused,
            focus,
            footer.as_deref(),
            &actions,
            theme,
        )
    } else if kind == GraphKind::Cpu {
        let actions = ["freq"];
        frame::render_full(
            buf,
            area,
            kind.title(),
            focused,
            focus,
            footer.as_deref(),
            &actions,
            theme,
        )
    } else {
        frame::render(
            buf,
            area,
            kind.title(),
            focused,
            focus,
            app.action_labels(panel),
            theme,
        )
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // Graphs only change when a sample is pushed (or the panel, style or
    // theme changes). Animation frames reuse the last rendered plot.
    let key = plot_key(history, kind, inner, style, theme, freq_view);
    let cached = history.cached_plot(key, |cached| {
        if let Some(cached) = cached {
            blit(buf, cached, inner);
            true
        } else {
            false
        }
    });
    if !cached {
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
            freq_view,
        );
        history.store_plot(key, scratch.clone());
        blit(buf, &scratch, inner);
    }

    // The CPU thread box shares the panel's right border, so its corner
    // rows end in tees on that border instead of a second vertical line.
    if kind == GraphKind::Cpu
        && let Some(box_rect) = thread_layout(inner, history.cores.len()).area
    {
        let color = if focused || focus > 0.01 {
            theme.accent
        } else {
            theme.dim
        };
        let style = Style::default().fg(color);
        put_glyph(buf, inner.right(), box_rect.y, '┤', style);
        put_glyph(buf, inner.right(), box_rect.bottom() - 1, '┤', style);
    }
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
    freq_view: bool,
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
        theme.text,
        theme.surface,
    ] {
        mix(color_key(color));
    }
    mix(kind as u64);
    mix(style as u64);
    mix(u64::from(freq_view));
    mix(u64::from(inner.x));
    mix(u64::from(inner.y));
    mix(u64::from(inner.width));
    mix(u64::from(inner.height));
    // The graph shifts only when a new sample arrives, so the sample
    // generation is the clock: between samples the cached plot is static.
    mix(history.generation());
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
    freq_view: bool,
) {
    match kind {
        GraphKind::Cpu => {
            // Upper half: total + per-core usage (or clock speed while the
            // `freq` button is active). Lower half: package temperature.
            let cpu_range = history.cpu_range();
            let temp_range = history.temp_range();
            let freq_range = history.freq_range();
            let use_freq = freq_view && freq_range.max > 0.0;
            let show_temp = temp_range.max > 0.0 && inner.height >= 5;

            // A per-thread box on the right; the graph keeps the rest.
            let threads = thread_layout(inner, history.cores.len());
            let plot = if threads.area.is_some() {
                // With the box the axis maximum lives in its top border,
                // leaving the full width for the waveform.
                threads.graph
            } else {
                let left_top = if use_freq {
                    let mut label = Label::new();
                    let _ = write!(label, "{:.0}MHz", freq_range.max);
                    label
                } else {
                    percent_label(cpu_range.max)
                };
                draw_axes(
                    buf,
                    threads.graph,
                    [left_top.as_str(), "0%", "", ""],
                    theme.accent,
                    theme.secondary,
                    theme.dim,
                )
            };

            let (top, bottom) = if show_temp {
                halves(plot)
            } else {
                (plot, Rect::default())
            };

            if use_freq {
                let freq_columns = cell_columns(&history.cpu_freq, top, style);
                let freq = [line_from(&freq_columns, theme.accent, theme)];
                graph::render_ranged(
                    buf,
                    top,
                    &freq,
                    freq_range.min,
                    freq_range.max.max(1.0),
                    style,
                    false,
                );
            } else {
                let total_columns = cell_columns(&history.cpu, top, style);
                let core_columns: Vec<Vec<f32>> = history
                    .cores
                    .iter()
                    .take(MAX_CORES)
                    .map(|core| cell_columns(core, top, style))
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
            }

            if show_temp && bottom.height > 0 {
                let temp_columns = cell_columns(&history.cpu_temp, bottom, style);
                let color = heat_color(last(&history.cpu_temp) * 100.0);
                let temp = [line_from(&temp_columns, color, theme)];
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

            if let Some(area) = threads.area {
                draw_threads(
                    buf, area, &threads, history, snapshot, cpu_range, temp_range, freq_range,
                    freq_view, theme,
                );
            } else {
                let mut value = Label::new();
                if use_freq {
                    let _ = write!(value, "{:.0}MHz", last(&history.cpu_freq));
                } else {
                    let _ = write!(
                        value,
                        "{:.0}%|{:.0}%",
                        cpu_range.max,
                        last(&history.cpu) * 100.0
                    );
                }
                if let Some(temp) = snapshot.cpu.temp_c {
                    let _ = write!(value, " {temp:.0}°C");
                }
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

            let ram_columns = cell_columns(&history.ram, top, style);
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
                let cached_columns = cell_columns(&history.ram_cached, bottom, style);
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
            let rx_columns = cell_columns(&history.net_rx, top, style);
            graph::render_styled(
                buf,
                top,
                &[line_from(&rx_columns, theme.accent, theme)],
                scale,
                style,
                false,
            );
            if bottom.height > 0 {
                let tx_columns = cell_columns(&history.net_tx, bottom, style);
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
        GraphKind::Disk => {
            // Upper half: aggregate read/write throughput. Lower half: the
            // used fraction of the mount selected in the disk panel.
            let io_range = history.disk_io_range();
            let used_range = history.disk_used_range();
            let left_top = rate_label(io_range.max);
            let right_top = percent_label(used_range.max);
            let plot = draw_axes(
                buf,
                inner,
                [left_top.as_str(), "0 B/s", right_top.as_str(), "0%"],
                theme.accent,
                theme.secondary,
                theme.dim,
            );
            let show_usage = plot.height >= 5;
            let (top, bottom) = if show_usage {
                halves(plot)
            } else {
                (plot, Rect::default())
            };
            let read = cell_columns(&history.disk_read, top, style);
            let write = cell_columns(&history.disk_write, top, style);
            graph::render_ranged(
                buf,
                top,
                &[
                    line_from(&read, theme.accent, theme),
                    line_from(&write, theme.secondary, theme),
                ],
                0.0,
                io_range.max.max(1.0),
                style,
                false,
            );
            if bottom.height > 0 {
                let used = cell_columns(&history.disk_used, bottom, style);
                graph::render_ranged(
                    buf,
                    bottom,
                    &[line_from(&used, theme.accent, theme)],
                    0.0,
                    1.0,
                    style,
                    true,
                );
            }
            let mut value = Label::new();
            let _ = write!(
                value,
                "R{} W{}",
                human_rate(last(&history.disk_read)),
                human_rate(last(&history.disk_write))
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

                let gpu_columns = cell_columns(&history.gpu, plot, style);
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

/// Sparkline width inside one thread row.
const THREAD_SPARK_WIDTH: usize = 8;

/// Geometry of the compact CPU thread box.
struct ThreadBox {
    /// Area left for the graph.
    graph: Rect,
    /// The box itself, when there is room for it. Its right border is the
    /// panel's right border, drawn as tees by the caller.
    area: Option<Rect>,
    index_width: usize,
    spark_width: usize,
    /// Fixed width of one thread column: index, sparkline, separator, temp,
    /// usage and trailing padding. Repeated per grid column.
    column_width: usize,
    /// Grid columns and rows per column actually used.
    columns: usize,
    rows: usize,
}

/// Reserves the right-hand side of `inner` for the per-thread box.
///
/// A single column of one row per thread is used when it fits the available
/// height. When the height would hide threads the box compacts sideways into
/// columns instead: four threads become 2x2 (or 4x1 at one row of height),
/// six become 3x2. The box reserves the minimum width those columns need so
/// the graph keeps at least [`MIN_GRAPH_WIDTH`] cells; otherwise it is skipped
/// and the caller falls back to a compact corner value.
fn thread_layout(inner: Rect, count: usize) -> ThreadBox {
    let index_width = digits(count.saturating_sub(1));
    let spark_width = THREAD_SPARK_WIDTH;
    let column_width = index_width + spark_width + 10;
    let available_rows = inner.height.saturating_sub(2) as usize;
    let none = || ThreadBox {
        graph: inner,
        area: None,
        index_width,
        spark_width,
        column_width,
        columns: 0,
        rows: 0,
    };
    if count == 0 || available_rows == 0 || inner.height < 3 {
        return none();
    }

    let (columns, rows) = if count <= available_rows {
        (1, count)
    } else {
        // Compact sideways using at most two body rows so the box stays a
        // shallow strip; with only one row of height it becomes a single row.
        let target_rows = available_rows.min(2);
        let columns = count.div_ceil(target_rows);
        let rows = count.div_ceil(columns);
        (columns, rows)
    };
    let box_width_usize = columns.saturating_mul(column_width).saturating_add(1);
    let Ok(box_width) = u16::try_from(box_width_usize) else {
        return none();
    };
    if inner.width < box_width.saturating_add(MIN_GRAPH_WIDTH) {
        return none();
    }
    let graph_width = inner.width - box_width;
    let box_height = rows as u16 + 2;
    let area = Rect {
        x: inner.x + graph_width,
        // Center the short box vertically instead of pinning it to the top,
        // which left all the spare height below it.
        y: inner.y + inner.height.saturating_sub(box_height) / 2,
        width: box_width,
        height: box_height,
    };
    let graph = Rect {
        width: graph_width,
        ..inner
    };
    ThreadBox {
        graph,
        area: Some(area),
        index_width,
        spark_width,
        column_width,
        columns,
        rows,
    }
}

/// Draws the thread box: axis max and current usage on the top border,
/// temperature (or clock) range on the bottom border, then one row per
/// thread with the index, a usage sparkline and the temperature and usage.
#[allow(clippy::too_many_arguments)]
fn draw_threads(
    buf: &mut Buffer,
    area: Rect,
    layout: &ThreadBox,
    history: &History,
    snapshot: &crate::metrics::SystemSnapshot,
    cpu_range: crate::history::Range,
    temp_range: crate::history::Range,
    freq_range: crate::history::Range,
    freq_view: bool,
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
    }
    put_glyph(buf, area.x, area.y, '┌', border);
    put_glyph(buf, area.x, bottom - 1, '└', border);

    let mut top_label = Label::new();
    if freq_view && freq_range.max > 0.0 {
        let _ = write!(
            top_label,
            "{:.0}|{:.0}MHz",
            freq_range.max,
            last(&history.cpu_freq)
        );
    } else {
        let _ = write!(
            top_label,
            "{:.0}%|{:.0}%",
            cpu_range.max,
            last(&history.cpu) * 100.0
        );
    }
    draw_box_label(buf, area, 0, top_label.as_str(), theme.accent);

    let mut range_label = Label::new();
    if snapshot.cpu.temp_c.is_some() && temp_range.max > 0.0 {
        let _ = write!(
            range_label,
            " {:.0} -{:.0}℃ ",
            temp_range.min, temp_range.max
        );
    }
    draw_box_label(
        buf,
        area,
        area.height - 1,
        range_label.as_str(),
        theme.muted,
    );

    let gray = theme.surface;
    let gray_space = Style::default().bg(gray);
    let usage_style = Style::default().fg(theme.accent).bg(gray);
    let sep_style = Style::default().fg(theme.muted).bg(gray);
    let temp_style = Style::default()
        .fg(heat_color(snapshot.cpu.temp_c.unwrap_or(0.0)))
        .bg(gray);
    let index_style = Style::default()
        .fg(Color::Rgb(20, 20, 20))
        .bg(Color::Rgb(230, 230, 230));

    if layout.rows == 0 || layout.columns == 0 {
        return;
    }
    let column_width = layout.column_width as u16;
    let content_start = area.x + 1;
    for (index, series) in history.cores.iter().enumerate() {
        // Column-major fill: 0 and 1 stack in the first column, 2 and 3 in
        // the next, and so on.
        let column = index / layout.rows;
        if column >= layout.columns {
            break;
        }
        let row = index % layout.rows;
        let x = content_start + column as u16 * column_width;
        let y = area.y + 1 + row as u16;
        let gray_start = x + layout.index_width as u16;
        let gray_end = x + column_width;

        let mut label = Label::new();
        let _ = write!(label, "{index:>width$}", width = layout.index_width);
        buf.set_string(x, y, label.as_str(), index_style);

        // One continuous gray band behind the sparkline, separator, labels
        // and trailing padding so no unpainted gap separates them.
        for gx in gray_start..gray_end {
            put_glyph(buf, gx, y, ' ', gray_space);
        }

        let mut spark = vec![0.0; layout.spark_width];
        series.strip(layout.spark_width, &mut spark);
        for (slot, value) in spark.iter().enumerate() {
            put_glyph(
                buf,
                gray_start + slot as u16,
                y,
                level_glyph(*value),
                usage_style,
            );
        }

        let sep_x = gray_start + layout.spark_width as u16;
        put_glyph(buf, sep_x, y, '│', sep_style);

        let temp_x = sep_x + 1;
        if let Some(temp) = snapshot.cpu.temp_c {
            let mut label = Label::new();
            let _ = write!(label, "{temp:.0}℃");
            buf.set_string(temp_x, y, label.as_str(), temp_style);
        }

        let usage_x = temp_x + 4;
        let mut label = Label::new();
        let _ = write!(label, "{:>3.0}%", last(series) * 100.0);
        buf.set_string(usage_x, y, label.as_str(), usage_style);
    }
}

/// Writes `─[text]` over a box border row, leaving the left corner intact.
fn draw_box_label(buf: &mut Buffer, area: Rect, row: u16, text: &str, color: Color) {
    if area.width < 6 || row >= area.height {
        return;
    }
    let width = area.width.saturating_sub(1);
    let mut label = Label::new();
    let _ = write!(label, "─[{text}]");
    let label = clip(label.as_str(), width);
    buf.set_string(area.x + 1, area.y + row, label, Style::default().fg(color));
}

/// Drive health summary for the disk graph footer, e.g. `sda health ok · 0 err`.
fn disk_footer(snapshot: &crate::metrics::SystemSnapshot) -> Option<String> {
    let health = snapshot.disk.health.first()?;
    let mut footer = String::new();
    let _ = write!(
        footer,
        "{} health ",
        health.device.trim_start_matches("/dev/")
    );
    match health.passed {
        Some(true) => footer.push_str("ok"),
        Some(false) => footer.push_str("FAIL"),
        None => footer.push_str("n/a"),
    }
    if let Some(used) = health.used_percent {
        let _ = write!(footer, " · {used}% worn");
    }
    if let Some(errors) = health.media_errors {
        let _ = write!(footer, " · {errors} err");
    }
    Some(footer)
}

/// Short model name with the live clock speed for the CPU graph footer, e.g.
/// `i5-4210U @ 2.70 GHz`.
fn cpu_footer(snapshot: &crate::metrics::SystemSnapshot) -> Option<String> {
    let model = short_cpu_model(&snapshot.cpu.model);
    let freq = snapshot.cpu.frequency_mhz;
    if model.is_empty() && freq == 0 {
        return None;
    }
    let mut footer = model;
    if freq > 0 {
        if !footer.is_empty() {
            footer.push_str(" @ ");
        } else {
            footer.push_str("@ ");
        }
        footer.push_str(&crate::ui::cpu::format_freq(freq));
    }
    Some(footer)
}

/// Strips vendor boilerplate and the static base clock from a CPU model name.
fn short_cpu_model(model: &str) -> String {
    let mut text = model.trim();
    if let Some((head, _)) = text.split_once(" CPU @") {
        text = head.trim();
    } else if let Some((head, _)) = text.split_once(" @") {
        text = head.trim();
    }
    let text = text.strip_prefix("Intel(R) Core(TM) ").unwrap_or(text);
    let text = text.strip_prefix("Intel(R) ").unwrap_or(text);
    let text = text.strip_prefix("AMD ").unwrap_or(text);
    text.trim().to_string()
}

/// Heat map for a temperature in Celsius: cool cyan, then green, yellow,
/// orange and red as the package heats up.
fn heat_color(temp: f32) -> Color {
    const STOPS: [(f32, Color); 5] = [
        (0.0, Color::Rgb(90, 200, 220)),
        (40.0, Color::Rgb(120, 220, 140)),
        (55.0, Color::Rgb(230, 220, 100)),
        (70.0, Color::Rgb(240, 160, 60)),
        (85.0, Color::Rgb(240, 80, 70)),
    ];
    let temp = if temp.is_finite() { temp } else { 0.0 };
    if temp <= STOPS[0].0 {
        return STOPS[0].1;
    }
    for pair in STOPS.windows(2) {
        let (lo_temp, lo_color) = pair[0];
        let (hi_temp, hi_color) = pair[1];
        if temp <= hi_temp {
            let t = (temp - lo_temp) / (hi_temp - lo_temp);
            return blend(lo_color, hi_color, t);
        }
    }
    STOPS[STOPS.len() - 1].1
}

fn put_glyph(buf: &mut Buffer, x: u16, y: u16, glyph: char, style: Style) {
    if x < buf.area.right() && y < buf.area.bottom() {
        let cell = &mut buf[(x, y)];
        cell.set_char(glyph);
        cell.set_style(style);
    }
}

/// Splits an area into an upper and a lower half sharing the midline.
pub(crate) fn halves(area: Rect) -> (Rect, Rect) {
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

/// Newest samples laid out one per cell column (right edge newest), then
/// repeated across the dot columns of a cell for the sub-cell glyph styles.
pub(crate) fn cell_columns(
    series: &Series,
    area: Rect,
    style: crate::config::GraphStyle,
) -> Vec<f32> {
    let cells = area.width as usize;
    let dots = column_width(area, style);
    let mut out = vec![0.0; dots];
    if cells == 0 || dots == 0 {
        return out;
    }
    let factor = (dots / cells).max(1);
    let mut samples = vec![0.0; cells];
    series.strip(cells.min(dots.div_ceil(factor)), &mut samples);
    for (cell, value) in samples.iter().enumerate() {
        let start = cell * factor;
        for slot in out.iter_mut().skip(start).take(factor) {
            *slot = *value;
        }
    }
    out
}

/// A line drawn from precomputed time columns.
pub(crate) fn line_from<'a>(columns: &'a [f32], color: Color, theme: &Theme) -> Line<'a> {
    Line {
        samples: Samples::Columns(columns),
        color,
        low: theme.background,
    }
}

/// Newest sample in a series, or `0.0` before anything was recorded.
pub(crate) fn last(series: &Series) -> f32 {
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
    // Shades of the accent drifting towards a cool seafoam, so the lines read
    // as one family instead of mixing the accent with the secondary colour.
    let cool = Color::Rgb(120, 210, 180);
    let mut tints = [theme.dim; MAX_CORES];
    for (index, tint) in tints.iter_mut().enumerate().take(count.min(MAX_CORES)) {
        let toward = 0.1 + 0.2 * ((index / 4) % 3) as f32;
        let base = blend(theme.accent, cool, toward);
        let shade = 0.6 + 0.12 * (index % 4) as f32;
        *tint = blend(theme.background, base, shade);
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
                model: String::new(),
                temp_c: Some(65.0),
            },
            ..SystemSnapshot::default()
        };
        let text = render_to_string(&app(snapshot), 60, 14, GraphKind::Cpu);
        assert!(text.contains("CPU GRAPH"));
        // Axis max and current usage share the box's top border, the full
        // range sits on its bottom border, and per-thread values inside.
        assert!(text.contains("%|50%]"), "axis max/current missing:\n{text}");
        assert!(text.contains("℃ ]"), "temperature range missing:\n{text}");
        assert!(text.contains("65℃"), "thread temperature missing:\n{text}");
        assert!(text.contains("20%"), "thread usage missing:\n{text}");
        assert!(text.contains("80%"), "thread usage missing:\n{text}");
        // The CPU graph is graph-only: it has [freq] but no [detail].
        assert!(text.contains("[freq]"), "freq button missing:\n{text}");
        assert!(
            !text.contains("[detail]"),
            "detail button should be gone:\n{text}"
        );
    }

    #[test]
    fn cpu_freq_view_swaps_the_upper_graph_and_keeps_temperature() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.25; 4],
                frequency_mhz: 2400,
                model: String::new(),
                temp_c: Some(65.0),
            },
            ..SystemSnapshot::default()
        };
        let mut app = app(snapshot);
        app.resize(Rect::new(0, 0, 120, 30));
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Up,
            ratatui::crossterm::event::KeyModifiers::ALT,
        ));
        // The focused CPU panel's action switches detail -> graph.
        app.handle_key(ratatui::crossterm::event::KeyCode::Char('g'));
        app.handle_key(ratatui::crossterm::event::KeyCode::Char('f'));
        assert!(app.cpu_freq_view());
        let text = render_to_string(&app, 100, 14, GraphKind::Cpu);
        assert!(
            text.contains("MHz]"),
            "frequency top border missing:\n{text}"
        );
        assert!(
            text.contains("℃ ]"),
            "temperature bottom range missing:\n{text}"
        );
        assert!(
            text.contains("65℃"),
            "per-thread temperatures should remain:\n{text}"
        );
    }

    #[test]
    fn cpu_graph_falls_back_to_a_corner_value_without_the_box() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.2, 0.8],
                frequency_mhz: 0,
                model: String::new(),
                temp_c: Some(65.0),
            },
            ..SystemSnapshot::default()
        };
        let text = render_to_string(&app(snapshot), 24, 10, GraphKind::Cpu);
        assert!(text.contains("50% 65°C"), "corner value missing:\n{text}");
    }

    #[test]
    fn cell_columns_give_each_sample_a_cell_and_expand_to_dots() {
        let mut series = Series::with_capacity(8);
        series.push(0.25);
        series.push(0.75);
        let area = Rect::new(0, 0, 6, 4);
        let braille = cell_columns(&series, area, GraphStyle::Braille);
        assert_eq!(braille.len(), 12, "two dot columns per cell");
        assert_eq!(&braille[8..], &[0.25, 0.25, 0.75, 0.75]);
        let eighths = cell_columns(&series, area, GraphStyle::Eighths);
        assert_eq!(eighths.len(), 6, "one column per cell");
        assert_eq!(&eighths[4..], &[0.25, 0.75]);
    }

    #[test]
    fn thread_box_takes_the_right_side_of_the_plot() {
        let inner = Rect::new(2, 1, 60, 20);
        let layout = thread_layout(inner, 4);
        let area = layout.area.expect("box should fit");
        assert_eq!(layout.index_width, 1);
        assert_eq!(area.right(), inner.right());
        assert_eq!(area.y, 1 + (20 - 6) / 2, "vertically centered");
        assert_eq!(area.height, 6, "two borders plus one row per thread");
        assert_eq!(layout.graph.right(), area.x);
        assert_eq!(layout.graph.height, inner.height);
        assert!(layout.graph.width >= MIN_GRAPH_WIDTH);
    }

    #[test]
    fn thread_box_widens_for_two_and_three_digit_indices() {
        let inner = Rect::new(0, 0, 90, 40);
        assert_eq!(thread_layout(inner, 4).index_width, 1);
        assert_eq!(thread_layout(inner, 12).index_width, 2);
        assert_eq!(thread_layout(inner, 101).index_width, 3);
        assert_eq!(thread_layout(inner, 100).index_width, 2);

        // Tiny plots keep the whole area for the graph.
        assert!(thread_layout(Rect::new(0, 0, 20, 6), 4).area.is_none());
        assert!(thread_layout(Rect::new(0, 0, 60, 3), 4).area.is_none());
    }

    #[test]
    fn thread_box_compacts_into_columns_when_height_is_short() {
        // Four threads with two body rows become 2x2, using two columns.
        let layout = thread_layout(Rect::new(0, 0, 80, 4), 4);
        let area = layout.area.expect("compact 2x2 box should fit");
        assert_eq!((layout.columns, layout.rows), (2, 2));
        assert_eq!(area.height, 4);
        assert_eq!(area.width, 2 * layout.column_width as u16 + 1);

        // One body row of height turns four threads into 4x1, not 1x4.
        let layout = thread_layout(Rect::new(0, 0, 90, 3), 4);
        let area = layout.area.expect("compact 4x1 box should fit");
        assert_eq!((layout.columns, layout.rows), (4, 1));
        assert_eq!(area.height, 3);

        // Six threads stay 3x2 even when three body rows are available.
        let layout = thread_layout(Rect::new(0, 0, 80, 5), 6);
        let area = layout.area.expect("compact 3x2 box should fit");
        assert_eq!((layout.columns, layout.rows), (3, 2));
        assert_eq!(area.height, 4);
        assert_eq!(area.width, 3 * layout.column_width as u16 + 1);
    }

    #[test]
    fn compact_thread_box_requires_width_for_every_column() {
        // Six threads need three columns; the graph must keep its minimum.
        let needed = thread_layout(Rect::new(0, 0, 100, 5), 6);
        let box_width = needed.area.expect("wide box").width;
        let full = box_width + MIN_GRAPH_WIDTH;
        assert!(thread_layout(Rect::new(0, 0, full, 5), 6).area.is_some());
        assert!(
            thread_layout(Rect::new(0, 0, full - 1, 5), 6)
                .area
                .is_none()
        );
    }

    #[test]
    fn compact_thread_box_fills_columns_top_to_bottom() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.25; 4],
                frequency_mhz: 0,
                model: String::new(),
                temp_c: Some(65.0),
            },
            ..SystemSnapshot::default()
        };
        let text = render_to_string(&app(snapshot), 100, 6, GraphKind::Cpu);
        let cells: Vec<char> = text.chars().collect();
        let row = |y: usize| -> String { cells[y * 100..(y + 1) * 100].iter().collect() };
        // Rows 0/5 are the panel border, 1/4 the box border, 2/3 the threads.
        assert_eq!(row(2).chars().nth(61), Some('0'));
        assert_eq!(row(2).chars().nth(80), Some('2'));
        assert_eq!(row(3).chars().nth(61), Some('1'));
        assert_eq!(row(3).chars().nth(80), Some('3'));
        assert_eq!(row(2).matches("65℃").count(), 2, "two columns:\n{}", row(2));
        assert_eq!(row(3).matches("65℃").count(), 2, "two columns:\n{}", row(3));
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
    fn heat_colors_run_from_cool_to_hot() {
        assert_eq!(heat_color(0.0), Color::Rgb(90, 200, 220));
        assert_eq!(heat_color(100.0), Color::Rgb(240, 80, 70));
        assert_ne!(heat_color(30.0), heat_color(80.0));
        // Non-finite input falls back to the cool end.
        assert_eq!(heat_color(f32::NAN), heat_color(0.0));
    }

    #[test]
    fn plot_key_changes_only_with_new_samples_or_geometry() {
        let mut history = History::new();
        let area = Rect::new(0, 0, 80, 20);
        let theme = &crate::theme::THEMES[0];
        let key = |history: &History, area| {
            plot_key(
                history,
                GraphKind::Cpu,
                area,
                crate::config::GraphStyle::Braille,
                theme,
                false,
            )
        };
        let first = key(&history, area);
        assert_eq!(first, key(&history, area), "cached between samples");
        assert_ne!(
            first,
            key(&history, Rect::new(0, 0, 81, 20)),
            "geometry invalidates the cache"
        );
        history.push(&SystemSnapshot::default());
        assert_ne!(first, key(&history, area), "a new sample invalidates it");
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
                model: String::new(),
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
            disk: crate::metrics::DiskSnapshot {
                storages: vec![crate::metrics::DiskStorage {
                    name: "sda".into(),
                    total: 8 * gib,
                    used: 4 * gib,
                    avail: 4 * gib,
                    mounts: 1,
                }],
                ..crate::metrics::DiskSnapshot::default()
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

        let disk = render_to_string(&app, 40, 14, GraphKind::Disk);
        assert!(disk.contains("/s"), "disk I/O axis missing:\n{disk}");
        assert!(disk.contains('%'), "disk usage axis missing:\n{disk}");
        assert!(disk.contains("DISK GRAPH"));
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
    fn cpu_footer_strips_vendor_boilerplate() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                frequency_mhz: 2700,
                model: "Intel(R) Core(TM) i5-4210U CPU @ 1.70GHz".into(),
                ..CpuSnapshot::default()
            },
            ..SystemSnapshot::default()
        };
        assert_eq!(short_cpu_model(&snapshot.cpu.model), "i5-4210U");
        assert_eq!(
            cpu_footer(&snapshot).as_deref(),
            Some("i5-4210U @ 2.70 GHz")
        );
        let text = render_to_string(&app(snapshot), 68, 14, GraphKind::Cpu);
        assert!(
            text.contains("[i5-4210U @ 2.70 GHz]"),
            "model footer missing:\n{text}"
        );
    }

    #[test]
    fn every_graph_style_renders() {
        let snapshot = SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.5; 4],
                frequency_mhz: 0,
                model: String::new(),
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
            GraphKind::Disk,
        ] {
            for _ in 0..4 {
                let _ = render_to_string(&app, 40, 16, kind);
                app.handle_key(ratatui::crossterm::event::KeyCode::Char('g'));
            }
        }
        assert_eq!(app.graph_style(), GraphStyle::Braille);
    }
}
