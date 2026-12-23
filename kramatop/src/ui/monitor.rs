//! Selected-process monitor: two share rings above one continuous graph box.
//!
//! The CPU and RAM rings paint the selection's share as solid background
//! regions. Below them, one row per selected process carries its own CPU/RAM
//! graph and an attached sidebar with name, sparklines, threads, usage and PID.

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
use crate::ui::graphs::{halves, line_from};
use crate::ui::memory::human_bytes_compact;

/// Narrowest graph row that still shows name, CPU, RAM and PID.
const MIN_ROW_HEIGHT: u16 = 4;

/// Gradient levels used by the sidebar sparklines.
const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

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
    let buf = f.buffer_mut();
    draw_container(buf, inner, app, &processes, &colors, theme);
}

/// Draws the monitor's single continuous container: the labelled CPU/RAM
/// share strips on top, then one graph row per process with shared dividers.
fn draw_container(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    processes: &[&ProcessInfo],
    colors: &[Color],
    theme: &Theme,
) {
    if area.width < 6 || area.height < 3 {
        return;
    }
    let border = Style::default().fg(theme.dim);
    let right = area.right() - 1;
    let bottom = area.bottom() - 1;

    for x in area.x..area.right() {
        put(buf, x, area.y, "─", border);
        put(buf, x, bottom, "─", border);
    }
    put(buf, area.x, area.y, "┌", border);
    put(buf, right, area.y, "┐", border);
    put(buf, area.x, bottom, "└", border);
    put(buf, right, bottom, "┘", border);
    for y in area.y + 1..bottom {
        put(buf, area.x, y, "│", border);
        put(buf, right, y, "│", border);
    }

    let mut y = area.y + 1;
    // The chart section is two rows (labels, solid shares) plus a divider. It
    // only appears with a multi-selection and when a full graph row remains.
    if processes.len() >= 2 && bottom.saturating_sub(y) >= 3 + MIN_ROW_HEIGHT {
        let mid = area.x + area.width / 2;
        buf.set_stringn(
            area.x + 2,
            y,
            "[Chart CPU]",
            (mid.saturating_sub(area.x + 2)) as usize,
            Style::default().fg(theme.muted),
        );
        buf.set_stringn(
            mid + 1,
            y,
            "[Chart RAM]",
            right.saturating_sub(mid + 1) as usize,
            Style::default().fg(theme.muted),
        );
        let strip = Rect::new(area.x + 1, y + 1, area.width - 2, 1);
        let left = strip.width / 2;
        let cpu: Vec<f32> = processes
            .iter()
            .map(|process| process.cpu.max(0.0))
            .collect();
        let ram: Vec<f32> = processes
            .iter()
            .map(|process| process.memory as f32)
            .collect();
        draw_share_strip(buf, Rect::new(strip.x, strip.y, left, 1), &cpu, colors);
        draw_share_strip(
            buf,
            Rect::new(strip.x + left, strip.y, strip.width - left, 1),
            &ram,
            colors,
        );
        draw_divider(buf, area, y + 2, theme);
        y += 3;
    }

    draw_rows(
        buf,
        Rect::new(area.x + 1, y, area.width - 2, bottom.saturating_sub(y)),
        app,
        processes,
        colors,
        theme,
    );
}

/// One row of solid process-color cells, split by relative share.
fn draw_share_strip(buf: &mut Buffer, area: Rect, weights: &[f32], colors: &[Color]) {
    let cells = allocate(area.width as usize, weights);
    let mut x = area.x;
    for (index, cells) in cells.iter().enumerate() {
        for _ in 0..*cells {
            if x >= area.right() {
                break;
            }
            let cell = &mut buf[(x, area.y)];
            cell.set_symbol(" ");
            cell.set_style(Style::default().bg(colors[index]));
            x += 1;
        }
    }
}

/// Horizontal divider between consecutive sections or rows.
fn draw_divider(buf: &mut Buffer, area: Rect, y: u16, theme: &Theme) {
    let style = Style::default().fg(theme.dim);
    put(buf, area.x, y, "├", style);
    for x in area.x + 1..area.right() - 1 {
        put(buf, x, y, "─", style);
    }
    put(buf, area.right() - 1, y, "┤", style);
}

/// Continuous box of consecutive graph rows, one per process, with shared
/// dividers instead of a separate top/bottom border around each row.
fn draw_rows(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    processes: &[&ProcessInfo],
    colors: &[Color],
    theme: &Theme,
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

    let mut y = area.y;
    for (index, process) in processes.iter().take(rows).enumerate() {
        let height = base + usize::from(index < extra);
        if height == 0 {
            break;
        }
        let row = Rect::new(area.x, y, area.width, height as u16);
        draw_graph_row(buf, row, app, process, colors[index], theme);
        y += height as u16;
        if index + 1 < rows {
            // Shared divider between consecutive rows.
            let style = Style::default().fg(theme.dim);
            put(buf, area.x.saturating_sub(1), y, "├", style);
            for x in area.x..area.right() - 1 {
                put(buf, x, y, "─", style);
            }
            put(buf, area.right(), y, "┤", style);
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
fn draw_graph_row(
    buf: &mut Buffer,
    area: Rect,
    app: &App,
    process: &ProcessInfo,
    color: Color,
    theme: &Theme,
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
    );
    draw_sidebar(buf, sidebar_x, area, process, track, color, theme);
}

/// Mirrored CPU/RAM history for one process.
fn draw_process_graph(
    buf: &mut Buffer,
    area: Rect,
    track: Option<&ProcessTrack>,
    style: crate::config::GraphStyle,
    theme: &Theme,
) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    let empty = Series::default();
    let (cpu, ram, cpu_range, ram_range) = match track {
        Some(track) => (
            &track.cpu,
            &track.ram,
            track.cpu_range().max / 100.0,
            track.ram_range().max,
        ),
        None => (&empty, &empty, 0.0, 0.0),
    };
    let (top, bottom) = halves(area);
    let cpu_max = cpu_range.max(0.01);
    let ram_max = ram_range.max(1.0);

    let cpu_columns = stretched_columns(cpu, top.width as usize);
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
        let ram_columns = stretched_columns(ram, bottom.width as usize);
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

/// Samples mapped across the whole width instead of left-padded with zeros,
/// so a young history fills the row rather than looking like a small box.
fn stretched_columns(series: &Series, width: usize) -> Vec<f32> {
    let mut out = vec![0.0; width];
    if width == 0 || series.len() == 0 {
        return out;
    }
    for (index, slot) in out.iter_mut().enumerate() {
        let t = if width <= 1 {
            1.0
        } else {
            index as f32 / (width - 1) as f32
        };
        let sample = (t * (series.len() - 1) as f32).round() as usize;
        *slot = series.get(sample).unwrap_or(0.0);
    }
    out
}

/// Sidebar attached to the right border: name on top, fields in the middle,
/// PID on the bottom.
fn draw_sidebar(
    buf: &mut Buffer,
    x: u16,
    area: Rect,
    process: &ProcessInfo,
    track: Option<&ProcessTrack>,
    color: Color,
    theme: &Theme,
) {
    let right = area.right();
    let bottom = area.bottom() - 1;
    if x >= right || area.height < 2 {
        return;
    }
    let border = Style::default().fg(theme.dim);

    // Top and bottom joins into the outer right border.
    put(buf, x, area.y, "┌", border);
    let mut label = SmallStr::<32>::new();
    let _ = write!(label, "[{}]", process.name);
    let room = right.saturating_sub(x + 1) as usize;
    let clipped = clip(label.as_str(), room);
    buf.set_stringn(x + 1, area.y, clipped, room, border);
    for fill in (x + 1 + clipped.chars().count() as u16)..right {
        put(buf, fill, area.y, "─", border);
    }
    put(buf, right, area.y, "┤", border);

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

    for y in area.y + 1..bottom {
        put(buf, x, y, "│", border);
        put(buf, right, y, "│", border);
        for cell in x + 1..right {
            put(buf, cell, y, " ", Style::default());
        }
    }

    // Fields, dropped from the bottom as the row gets shorter.
    let content = bottom.saturating_sub(area.y + 1) as usize;
    if content == 0 {
        return;
    }
    let field_x = x + 1;
    let field_w = right.saturating_sub(field_x) as usize;
    let cpu_max = track.map_or(1.0, |t| (t.cpu_range().max / 100.0).max(0.01));
    let ram_max = track.map_or(1.0, |t| t.ram_range().max.max(1.0));
    let spark_w = field_w.saturating_sub(4);

    let mut row = area.y + 1;
    if content >= 1 {
        draw_spark_field(
            buf,
            field_x,
            row,
            field_w,
            "CPU",
            track.map(|t| &t.cpu),
            spark_w,
            cpu_max,
            theme.accent,
            theme,
        );
        row += 1;
    }
    if content >= 2 {
        draw_spark_field(
            buf,
            field_x,
            row,
            field_w,
            "RAM",
            track.map(|t| &t.ram),
            spark_w,
            ram_max,
            theme.secondary,
            theme,
        );
        row += 1;
    }
    if content >= 3 {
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
    if content >= 4 {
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

    // The name label carries the process color.
    let name_y = area.y;
    let mut name = SmallStr::<32>::new();
    let _ = write!(name, "[{}]", process.name);
    let room = right.saturating_sub(x + 1) as usize;
    let clipped = clip(name.as_str(), room);
    buf.set_stringn(x + 1, name_y, clipped, room, Style::default().fg(color));
}

/// `CPU ` or `RAM ` plus a compact sparkline.
#[allow(clippy::too_many_arguments)]
fn draw_spark_field(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: usize,
    name: &str,
    series: Option<&Series>,
    spark_w: usize,
    max: f32,
    color: Color,
    theme: &Theme,
) {
    let mut head = SmallStr::<8>::new();
    let _ = write!(head, "{name} ");
    buf.set_stringn(x, y, head.as_str(), width, Style::default().fg(theme.muted));
    if spark_w == 0 {
        return;
    }
    let mut samples = vec![0.0; spark_w];
    if let Some(series) = series {
        series.strip(spark_w, &mut samples);
    }
    let mut out = String::with_capacity(spark_w);
    for value in samples {
        let level = ((value / max).clamp(0.0, 1.0) * 7.0) as usize;
        out.push(LEVELS[level.min(LEVELS.len() - 1)]);
    }
    buf.set_stringn(
        x + head.as_str().chars().count() as u16,
        y,
        &out,
        spark_w,
        Style::default().fg(color),
    );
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
    fn share_strips_are_solid_backgrounds() {
        let theme = &crate::theme::THEMES[0];
        let a = process(1, "first", 60.0);
        let b = process(2, "second", 20.0);
        let colors = selection_colors(&[&a, &b], theme);
        let mut buf = Buffer::empty(Rect::new(0, 0, 18, 1));
        draw_share_strip(&mut buf, Rect::new(0, 0, 18, 1), &[60.0, 20.0], &colors);
        for x in 0..18 {
            assert_eq!(buf[(x, 0)].symbol(), " ", "strip carries no glyph");
        }
        assert_eq!(buf[(0, 0)].bg, colors[0]);
        assert_eq!(buf[(17, 0)].bg, colors[1]);
    }

    #[test]
    fn chart_and_rows_share_one_container() {
        let mut app = app(vec![process(1, "alpha", 60.0), process(2, "beta", 20.0)]);
        app.resize(Rect::new(0, 0, 120, 40));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(app.monitor_open());
        // Mark a second process so the chart row appears.
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        app.handle_key(ratatui::crossterm::event::KeyCode::Down);
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        let processes = app.monitor_processes();
        assert_eq!(processes.len(), 2);
        let colors = selection_colors(&processes, &crate::theme::THEMES[0]);
        let mut buf = Buffer::empty(Rect::new(0, 0, 60, 18));
        draw_container(
            &mut buf,
            Rect::new(0, 0, 60, 18),
            &app,
            &processes,
            &colors,
            &crate::theme::THEMES[0],
        );
        let text: String = buf.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("[Chart CPU]"), "{text}");
        assert!(text.contains("[Chart RAM]"), "{text}");
        assert!(text.contains("├"), "shared divider missing: {text}");
        assert!(text.contains("[alpha]"), "{text}");
        assert!(text.contains("[1]"), "{text}");
        assert!(text.contains("Thread 4"), "{text}");
    }

    #[test]
    fn single_selection_skips_the_charts() {
        let mut app = app(vec![process(42, "alpha", 25.0)]);
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(app.monitor_open());
        assert!(app.monitor_processes().len() < 2);
        let text = screen(&app, 80, 24);
        assert!(text.contains("[alpha]"), "{text}");
        assert!(!text.contains("[Chart CPU]"), "{text}");
    }

    #[test]
    fn empty_selection_does_not_open_the_container() {
        let mut app = app(Vec::new());
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(!app.monitor_open());
    }
}
