//! Selected-process monitor: two share rings above per-process graph rows.
//!
//! The CPU and RAM rings paint the selection's share as solid background
//! regions. Below them, one row per selected process carries its own CPU/RAM
//! graph on a shared comparative scale and a compact centered sidebar with
//! name, threads, usage and PID. Everything sits directly in the panel frame;
//! dividers tee into its border.

use core::fmt::Write as _;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::history::{ProcessTrack, Series};
use crate::layout::Panel;
use crate::metrics::ProcessInfo;
use crate::theme::Theme;
use crate::ui::frame;
use crate::ui::graph;
use crate::ui::graphs::{cell_columns, halves, line_from};
use crate::ui::memory::human_bytes_compact;

/// Width of one share ring.
const RING_WIDTH: u16 = 18;

/// Tallest the ring row gets.
const RING_HEIGHT: u16 = 8;

/// Narrowest graph row that still shows name, CPU, RAM and PID.
const MIN_ROW_HEIGHT: u16 = 4;

/// Which share a ring paints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RingMetric {
    Cpu,
    Ram,
}

impl RingMetric {
    fn caption(self) -> &'static str {
        match self {
            RingMetric::Cpu => "CPU",
            RingMetric::Ram => "RAM",
        }
    }

    fn weight(self, process: &ProcessInfo) -> f32 {
        match self {
            RingMetric::Cpu => process.cpu.max(0.0),
            RingMetric::Ram => process.memory as f32,
        }
    }
}

/// A process keeps its color when the selection order changes: the hue comes
/// from a hash of its name and PID, and collisions rotate to a free hue.
fn selection_colors(processes: &[&ProcessInfo], _theme: &Theme) -> Vec<Color> {
    let mut colors: Vec<Color> = Vec::with_capacity(processes.len());
    for process in processes {
        let mut shift = 0u32;
        let mut color = process_color(process, shift);
        while colors.contains(&color) {
            shift += 1;
            color = process_color(process, shift);
        }
        colors.push(color);
    }
    colors
}

/// Saturated RGB color for a process, stable across runs.
fn process_color(process: &ProcessInfo, shift: u32) -> Color {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in process.name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= u64::from(process.pid);
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    let hue = (hash.wrapping_add(u64::from(shift) * 53) % 360) as f32;
    hsv(hue, 0.55, 0.92)
}

/// HSV to RGB with hue in degrees.
fn hsv(hue: f32, saturation: f32, value: f32) -> Color {
    let hue = hue.rem_euclid(360.0) / 60.0;
    let chroma = value * saturation;
    let x = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (r, g, b) = match hue as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = value - chroma;
    let to = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color::Rgb(to(r), to(g), to(b))
}

/// Splits `width` cells across `weights` proportionally using the largest
/// remainder. No minimum is reserved: a process with a tiny share can get no
/// cell, which is the honest relative fill.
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

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if !app.monitor_open() {
        return;
    }
    let processes = app.monitor_processes();
    let inner = frame::render(
        f.buffer_mut(),
        area,
        "MONITOR",
        app.focused_panel() == Panel::Monitor,
        app.focus_progress(Panel::Monitor),
        &[],
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if processes.is_empty() {
        draw_message(f.buffer_mut(), inner, "no process selected", theme);
        return;
    }
    let colors = selection_colors(&processes, theme);
    let border = frame::border_color(
        theme,
        app.focused_panel() == Panel::Monitor,
        app.focus_progress(Panel::Monitor),
    );
    let buf = f.buffer_mut();

    // Two rings share one row with equal gaps around and between them; a
    // single selection has no rings. Cards win when short: only spend rows on
    // the rings when a full graph row still fits below them.
    let multi = processes.len() >= 2;
    let ring_height = if multi && inner.height >= RING_HEIGHT + 1 + MIN_ROW_HEIGHT {
        RING_HEIGHT
    } else {
        0
    };
    if ring_height >= 4
        && let Some((cpu, ram)) = ring_rects(Rect::new(inner.x, inner.y, inner.width, ring_height))
    {
        draw_ring(buf, cpu, &processes, &colors, RingMetric::Cpu);
        draw_ring(buf, ram, &processes, &colors, RingMetric::Ram);
        draw_divider(buf, inner, inner.y + ring_height, border);
    }

    let graph_y = if ring_height >= 4 {
        inner.y + ring_height + 1
    } else {
        inner.y
    };
    let graph_area = Rect {
        y: graph_y,
        height: inner.bottom().saturating_sub(graph_y),
        ..inner
    };
    if graph_area.height >= MIN_ROW_HEIGHT {
        draw_rows(buf, graph_area, app, &processes, &colors, theme, border);
    }
}

/// Places the CPU and RAM rings with three equal gaps: left, between, right.
fn ring_rects(area: Rect) -> Option<(Rect, Rect)> {
    if area.width < 12 || area.height < 4 {
        return None;
    }
    let ring_w = RING_WIDTH
        .min((area.width.saturating_sub(3)) / 2)
        .min(area.width / 2);
    if ring_w < 6 {
        return None;
    }
    let extra = area.width.saturating_sub(ring_w * 2);
    let base = extra / 3;
    let rem = extra % 3;
    let left_gap = base + u16::from(rem >= 1);
    let mid_gap = base + u16::from(rem >= 2);
    let x1 = area.x + left_gap;
    let x2 = x1 + ring_w + mid_gap;
    Some((
        Rect::new(x1, area.y, ring_w, area.height),
        Rect::new(x2, area.y, ring_w, area.height),
    ))
}

/// Draws one share ring: the ring itself is the region, split clockwise by
/// the metric's share. The hole holds the caption and the selection legend.
fn draw_ring(
    buf: &mut Buffer,
    area: Rect,
    processes: &[&ProcessInfo],
    colors: &[Color],
    metric: RingMetric,
) {
    let width = area.width.min(RING_WIDTH);
    let height = area.height.min(RING_HEIGHT);
    if width < 6 || height < 4 {
        return;
    }
    let count = processes.len().min(4);
    let weights: Vec<f32> = processes
        .iter()
        .take(count)
        .map(|process| metric.weight(process))
        .collect();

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

    let cells = allocate(ring.len(), &weights);
    let mut slot = 0;
    for (index, cells) in cells.iter().enumerate() {
        for _ in 0..*cells {
            if let Some((x, y)) = ring.get(slot) {
                let cell = &mut buf[(area.x + x, area.y + y)];
                cell.set_symbol(" ");
                cell.set_style(Style::default().bg(colors[index]));
            }
            slot += 1;
        }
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
        metric.caption(),
        hole.width as usize,
        Style::default().fg(colors.first().copied().unwrap_or(Color::Reset)),
    );
    for (index, process) in processes.iter().take(4).enumerate() {
        let y = hole.y + 1 + index as u16;
        if y >= hole.bottom() {
            break;
        }
        let mut label = SmallStr::<24>::new();
        let _ = write!(label, "{index}");
        buf.set_stringn(
            hole.x,
            y,
            label.as_str(),
            1,
            Style::default().fg(colors[index]),
        );
        let room = hole.width.saturating_sub(2) as usize;
        let name: String = process.name.chars().take(room).collect();
        buf.set_stringn(
            hole.x + 2,
            y,
            &name,
            room,
            Style::default().fg(colors[index]),
        );
    }
}

/// Clockwise angle (0 at the top) and radius of a ring cell, with the cell
/// aspect folded in so corner cells order like a circle.
fn ring_key(cell: (u16, u16), cx: f32, cy: f32) -> (f32, f32) {
    let dx = f32::from(cell.0) - cx;
    let dy = (f32::from(cell.1) - cy) * 2.0;
    (
        dx.atan2(-dy).rem_euclid(std::f32::consts::TAU),
        dx.hypot(dy),
    )
}

/// Horizontal divider teeing into the panel's own left and right borders.
fn draw_divider(buf: &mut Buffer, area: Rect, y: u16, border: Color) {
    let style = Style::default().fg(border);
    put(buf, area.x.saturating_sub(1), y, "├", style);
    for x in area.x..area.right() {
        put(buf, x, y, "─", style);
    }
    put(buf, area.right(), y, "┤", style);
}

/// Consecutive graph rows, one per process, separated by shared dividers
/// that tee into the panel border (no extra box inside the panel).
#[allow(clippy::too_many_arguments)]
fn draw_rows(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    processes: &[&ProcessInfo],
    colors: &[Color],
    theme: &Theme,
    border: Color,
) {
    if area.width < 8 || area.height < MIN_ROW_HEIGHT {
        return;
    }
    let selected = processes.len().min(4);
    let available = area.height as usize;
    let fit = ((available + 1) / (MIN_ROW_HEIGHT as usize + 1)).max(1);
    let rows = selected.min(fit);
    if rows == 0 {
        return;
    }
    let gaps = rows.saturating_sub(1);
    let content = available.saturating_sub(gaps);
    let base = content / rows;
    let extra = content % rows;

    // One shared scale per metric so the rows compare against each other:
    // the busiest process sets the height, the quiet ones stay proportional.
    let mut cpu_max = 0.0_f32;
    let mut ram_max = 0.0_f32;
    for process in processes.iter().take(rows) {
        cpu_max = cpu_max.max(process.cpu.max(0.0) / 100.0);
        ram_max = ram_max.max(process.memory as f32);
        if let Some(track) = app.history().process_track(process.pid) {
            cpu_max = cpu_max.max(track.cpu_range().max / 100.0);
            ram_max = ram_max.max(track.ram_range().max);
        }
    }
    let cpu_max = cpu_max.max(0.01);
    let ram_max = ram_max.max(1.0);

    let mut y = area.y;
    for (index, process) in processes.iter().take(rows).enumerate() {
        let height = base + usize::from(index < extra);
        if height == 0 {
            break;
        }
        let row = Rect::new(area.x, y, area.width, height as u16);
        draw_graph_row(
            buf,
            row,
            app,
            process,
            colors[index],
            theme,
            border,
            cpu_max,
            ram_max,
        );
        y += height as u16;
        if index + 1 < rows {
            draw_divider(buf, area, y, border);
            y += 1;
        }
    }

    if selected > rows {
        let mut text = SmallStr::<16>::new();
        let _ = write!(text, "[{rows} of {selected}]");
        let width = text.as_str().chars().count() as u16;
        let x = area.x + area.width.saturating_sub(width) / 2;
        buf.set_stringn(
            x,
            area.bottom(),
            text.as_str(),
            width as usize,
            Style::default().fg(theme.muted),
        );
    }
}

/// One graph row: CPU/RAM plot on the left and an attached sidebar on the
/// right. The sidebar shares the outer right border via `┤` tees.
#[allow(clippy::too_many_arguments)]
fn draw_graph_row(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    process: &ProcessInfo,
    color: Color,
    theme: &Theme,
    border: Color,
    cpu_max: f32,
    ram_max: f32,
) {
    if area.width < 10 || area.height == 0 {
        return;
    }
    let sidebar_w = (area.width / 3)
        .clamp(12, 20)
        .min(area.width.saturating_sub(6));
    let sidebar_x = area.right() - sidebar_w;
    let track = app.history().process_track(process.pid);
    let graph_area = Rect {
        width: sidebar_x.saturating_sub(area.x),
        ..area
    };
    // Solid block levels, not braille: the card graph reads as bars.
    draw_process_graph(
        buf,
        graph_area,
        track,
        crate::config::GraphStyle::Eighths,
        theme,
        cpu_max,
        ram_max,
    );
    draw_sidebar(buf, sidebar_x, area, process, color, theme, border);
}

/// Mirrored CPU/RAM history for one process, drawn on the shared scales.
#[allow(clippy::too_many_arguments)]
fn draw_process_graph(
    buf: &mut Buffer,
    area: Rect,
    track: Option<&ProcessTrack>,
    style: crate::config::GraphStyle,
    theme: &Theme,
    cpu_max: f32,
    ram_max: f32,
) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    let empty = Series::default();
    let (cpu, ram) = match track {
        Some(track) => (&track.cpu, &track.ram),
        None => (&empty, &empty),
    };
    let (top, bottom) = halves(area);

    let cpu_columns = cell_columns(cpu, top, style);
    graph::render_ranged(
        buf,
        top,
        &[line_from(&cpu_columns, theme.accent, theme)],
        0.0,
        cpu_max,
        style,
        false,
    );
    if bottom.height > 0 {
        let ram_columns = cell_columns(ram, bottom, style);
        graph::render_ranged(
            buf,
            bottom,
            &[line_from(&ram_columns, theme.secondary, theme)],
            0.0,
            ram_max,
            style,
            true,
        );
    }
}

/// Compact sidebar box held against the right border, vertically centered
/// in the row like the CPU thread box. It only carries Thread and the CPU/RAM
/// usage values; the sparks were removed to keep the box small.
#[allow(clippy::too_many_arguments)]
fn draw_sidebar(
    buf: &mut Buffer,
    x: u16,
    area: Rect,
    process: &ProcessInfo,
    color: Color,
    theme: &Theme,
    border_color: Color,
) {
    let right = area.right();
    if x + 4 >= right || area.height < 3 {
        return;
    }
    // Name + fields + PID; two content rows (Thread, Usage).
    let box_height = area.height.min(4);
    let top = area.y + area.height.saturating_sub(box_height) / 2;
    let bottom = top + box_height - 1;
    let border = Style::default().fg(border_color);

    draw_exe_path(
        buf,
        x + 1,
        area.right().saturating_sub(1),
        area.y,
        area.bottom(),
        top,
        bottom,
        &process.exe,
        theme,
    );

    // Top border: `┌[name]───┤` into the panel's right border.
    put(buf, x, top, "┌", border);
    let mut label = SmallStr::<32>::new();
    let _ = write!(label, "[{}]", process.name);
    let room = right.saturating_sub(x + 1) as usize;
    let clipped = clip(label.as_str(), room);
    buf.set_stringn(x + 1, top, clipped, room, Style::default().fg(color));
    for fill in (x + 1 + clipped.chars().count() as u16)..right {
        put(buf, fill, top, "─", border);
    }
    put(buf, right, top, "┤", border);

    // Bottom border: `└[pid]────┤`.
    put(buf, x, bottom, "└", border);
    let mut pid = SmallStr::<16>::new();
    let _ = write!(pid, "[{}]", process.pid);
    let room = right.saturating_sub(x + 1) as usize;
    let clipped = clip(pid.as_str(), room);
    buf.set_stringn(x + 1, bottom, clipped, room, border);
    for fill in (x + 1 + clipped.chars().count() as u16)..right {
        put(buf, fill, bottom, "─", border);
    }
    put(buf, right, bottom, "┤", border);

    for y in top + 1..bottom {
        put(buf, x, y, "│", border);
        put(buf, right, y, "│", border);
        for cell in x + 1..right {
            put(buf, cell, y, " ", Style::default());
        }
    }

    let field_x = x + 1;
    let field_w = right.saturating_sub(field_x) as usize;
    let mut row = top + 1;
    if row < bottom {
        let mut text = SmallStr::<32>::new();
        let _ = write!(text, "Thread {}", process.threads);
        buf.set_stringn(
            field_x,
            row,
            text.as_str(),
            field_w,
            Style::default().fg(theme.text),
        );
        row += 1;
    }
    if row < bottom {
        let mut text = SmallStr::<48>::new();
        let _ = write!(
            text,
            "Usage: {:.0}% {}",
            process.cpu,
            human_bytes_compact(process.memory)
        );
        buf.set_stringn(
            field_x,
            row,
            text.as_str(),
            field_w,
            Style::default().fg(theme.muted),
        );
    }
}

/// Fills the empty margin above or below the compact sidebar with the
/// process's executable path, wrapped on `/` boundaries.
#[allow(clippy::too_many_arguments)]
fn draw_exe_path(
    buf: &mut Buffer,
    x: u16,
    right: u16,
    area_top: u16,
    area_bottom: u16,
    box_top: u16,
    box_bottom: u16,
    exe: &str,
    theme: &Theme,
) {
    if exe.is_empty() || x >= right {
        return;
    }
    let width = (right - x) as usize;
    let above = box_top.saturating_sub(area_top) as usize;
    let below = area_bottom.saturating_sub(box_bottom + 1) as usize;
    let max_lines = above.max(below);
    if max_lines == 0 || width == 0 {
        return;
    }
    let lines = wrap_path(exe, width, max_lines);
    let y = if above >= lines.len() {
        box_top - lines.len() as u16
    } else {
        box_bottom + 1
    };
    for (index, line) in lines.iter().enumerate() {
        let row = y + index as u16;
        for cell in x..right {
            put(buf, cell, row, " ", Style::default());
        }
        buf.set_stringn(x, row, line, width, Style::default().fg(theme.muted));
    }
}

/// Wraps `path` into at most `max_lines` slices of `width` chars, preferring
/// a break just after `/` so path segments stay readable.
fn wrap_path(path: &str, width: usize, max_lines: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = path;
    while !rest.is_empty() && lines.len() < max_lines {
        if rest.chars().count() <= width {
            lines.push(rest);
            break;
        }
        let cut = rest
            .char_indices()
            .nth(width)
            .map(|(index, _)| index)
            .unwrap_or(rest.len());
        let window = &rest[..cut];
        let split = window
            .rfind('/')
            .filter(|&index| index > 0)
            .map(|index| index + 1)
            .unwrap_or(cut);
        lines.push(&rest[..split]);
        rest = &rest[split..];
    }
    lines
}

fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, style: Style) {
    if x < buf.area.right() && y < buf.area.bottom() {
        buf.set_string(x, y, text, style);
    }
}

fn clip(text: &str, width: usize) -> &str {
    match text.char_indices().nth(width) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

fn draw_message(buf: &mut Buffer, area: Rect, text: &str, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let _ = buf.set_stringn(
        area.x,
        area.y + area.height / 2,
        text,
        area.width as usize,
        Style::default().fg(theme.muted),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::metrics::{Metrics, SystemSnapshot};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    struct Fixed(SystemSnapshot);

    impl Metrics for Fixed {
        fn sample(&mut self) -> SystemSnapshot {
            self.0.clone()
        }
    }

    fn process(pid: u32, name: &str, cpu: f32) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.into(),
            cpu,
            memory: 128 * 1024 * 1024,
            state: 'R',
            threads: 4,
            exe: format!("/usr/bin/{name}"),
            activity: [0; 5],
        }
    }

    fn app(processes: Vec<ProcessInfo>) -> App {
        App::new(
            Box::new(Fixed(SystemSnapshot {
                processes,
                ..SystemSnapshot::default()
            })),
            Config::default(),
        )
    }

    fn render_buffer(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render(frame, app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn screen(app: &App, width: u16, height: u16) -> String {
        render_buffer(app, width, height)
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn allocate_is_purely_relative() {
        assert_eq!(allocate(18, &[60.0, 20.0, 15.0]), vec![11, 4, 3]);
        // A tiny share gets no reserved cell.
        assert_eq!(allocate(18, &[1000.0, 1.0, 1.0]), vec![18, 0, 0]);
        // All zero weights cannot invent a split.
        assert_eq!(allocate(18, &[0.0, 0.0]), vec![0, 0]);
        assert_eq!(allocate(0, &[1.0]), vec![0]);
    }

    #[test]
    fn process_colors_are_stable_per_process() {
        let theme = &crate::theme::THEMES[0];
        let a = process(1, "alpha", 1.0);
        let b = process(2, "beta", 1.0);
        let first = selection_colors(&[&a, &b], theme);
        assert_eq!(first, selection_colors(&[&a, &b], theme));
        assert_eq!(first[0], selection_colors(&[&a], theme)[0]);
        assert_ne!(
            first[0], first[1],
            "distinct selections get distinct colors"
        );
    }

    #[test]
    fn rings_are_spaced_evenly() {
        let (cpu, ram) = ring_rects(Rect::new(0, 0, 56, RING_HEIGHT)).expect("two rings fit");
        assert_eq!(cpu.width, RING_WIDTH);
        assert_eq!(ram.width, RING_WIDTH);
        let left = cpu.x;
        let middle = ram.x - cpu.right();
        let right = 56 - ram.right();
        let gaps = [left, middle, right];
        let min = *gaps.iter().min().unwrap();
        let max = *gaps.iter().max().unwrap();
        assert!(middle > 0, "rings must not touch");
        assert!(max - min <= 1, "gaps differ by at most one cell: {gaps:?}");
    }

    #[test]
    fn ring_regions_are_solid_backgrounds() {
        let theme = &crate::theme::THEMES[0];
        let a = process(1, "first", 60.0);
        let b = process(2, "second", 20.0);
        let colors = selection_colors(&[&a, &b], theme);
        let mut buf = Buffer::empty(Rect::new(0, 0, 18, 8));
        draw_ring(
            &mut buf,
            Rect::new(0, 0, 18, 8),
            &[&a, &b],
            &colors,
            RingMetric::Cpu,
        );

        let mut seen = std::collections::BTreeSet::new();
        for y in 0..8 {
            for x in 0..18 {
                let hole = (2..16).contains(&x) && (1..7).contains(&y);
                if hole {
                    continue;
                }
                assert_eq!(buf[(x, y)].symbol(), " ", "ring carries no glyph");
                let bg = buf[(x, y)].bg;
                assert!(
                    bg == colors[0] || bg == colors[1],
                    "ring cell ({x},{y}) has {bg:?}"
                );
                seen.insert(format!("{bg:?}"));
            }
        }
        assert_eq!(seen.len(), 2, "one solid region per process");
    }

    #[test]
    fn two_rings_can_use_different_shares() {
        let theme = &crate::theme::THEMES[0];
        let a = process(1, "first", 60.0);
        let b = process(2, "second", 20.0);
        let colors = selection_colors(&[&a, &b], theme);
        let mut cpu = Buffer::empty(Rect::new(0, 0, 18, 8));
        let mut ram = Buffer::empty(Rect::new(0, 0, 18, 8));
        draw_ring(
            &mut cpu,
            Rect::new(0, 0, 18, 8),
            &[&a, &b],
            &colors,
            RingMetric::Cpu,
        );
        draw_ring(
            &mut ram,
            Rect::new(0, 0, 18, 8),
            &[&a, &b],
            &colors,
            RingMetric::Ram,
        );
        let count = |buf: &Buffer| {
            (0..8)
                .flat_map(|y| (0..18).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let hole = (2..16).contains(&x) && (1..7).contains(&y);
                    !hole && buf[(x, y)].bg == colors[0]
                })
                .count()
        };
        assert_ne!(count(&cpu), count(&ram), "CPU and RAM shares differ");
    }

    #[test]
    fn rings_and_rows_attach_to_the_panel_without_an_inner_box() {
        let mut app = app(vec![process(1, "alpha", 60.0), process(2, "beta", 20.0)]);
        app.resize(Rect::new(0, 0, 120, 40));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(app.monitor_open());
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        app.handle_key(ratatui::crossterm::event::KeyCode::Down);
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        assert_eq!(app.monitor_processes().len(), 2);
        let text = screen(&app, 120, 40);
        assert!(text.contains("[alpha]"), "{text}");
        assert!(text.contains("[1]"), "{text}");
        assert!(text.contains("Thread 4"), "{text}");
        assert!(text.contains("├"), "shared dividers missing: {text}");
    }

    #[test]
    fn sidebar_fills_empty_margin_with_executable_path() {
        let theme = &crate::theme::THEMES[0];
        let process = ProcessInfo {
            exe: "/usr/local/bin/custom/bench_worker".into(),
            ..process(42, "bench", 15.0)
        };
        let color = selection_colors(&[&process], theme)[0];
        let area = Rect::new(0, 0, 30, 12);
        let mut buf = Buffer::empty(area);
        draw_sidebar(&mut buf, 8, area, &process, color, theme, theme.dim);
        let text: String = buf.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("/usr/local/bin/"), "{text}");
        assert!(text.contains("custom/bench_worker"), "{text}");
        // Path sits above the centered box, not over its border.
        assert_eq!(buf[(8, 4)].symbol(), "┌");
    }

    #[test]
    fn sidebar_is_compact_and_centered_with_only_thread_and_usage() {
        let theme = &crate::theme::THEMES[0];
        let process = process(42, "alpha", 15.0);
        let color = selection_colors(&[&process], theme)[0];
        let area = Rect::new(0, 0, 30, 10);
        let mut buf = Buffer::empty(area);
        draw_sidebar(&mut buf, 8, area, &process, color, theme, theme.dim);
        let text: String = buf.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("Thread 4"), "{text}");
        assert!(text.contains("Usage: 15%"), "{text}");
        assert!(!text.contains("CPU "), "sparkline field removed: {text}");
        assert!(!text.contains("RAM "), "sparkline field removed: {text}");
        // Box height is 4 and vertically centered in a 10-row row.
        assert_eq!(buf[(8, 3)].symbol(), "┌");
        assert_eq!(buf[(8, 6)].symbol(), "└");
        assert_eq!(buf[(8, 2)].symbol(), " ");
        assert_eq!(buf[(8, 7)].symbol(), " ");
    }

    #[test]
    fn single_selection_skips_the_rings() {
        let mut app = app(vec![process(42, "alpha", 25.0)]);
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(app.monitor_open());
        assert!(app.monitor_processes().len() < 2);
        let text = screen(&app, 80, 24);
        assert!(text.contains("[alpha]"), "{text}");
        assert!(!text.contains("├"), "single selection has no ring divider");
    }

    #[test]
    fn empty_selection_does_not_open_the_container() {
        let mut app = app(Vec::new());
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(!app.monitor_open());
    }
}
