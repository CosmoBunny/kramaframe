//! Selected-process monitor: its own panel with a selection strip and table.
//!
//! With several processes selected, a solid color strip over a legend shows
//! each process's CPU share, painted as that process's background color.
//! Beside it a compact table lists each process with its id, CPU, memory and
//! thread count. A single selection has no strip: the table and the mirrored
//! CPU/RAM graph fill the panel instead.

use core::fmt::Write as _;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::layout::Panel;
use crate::metrics::ProcessInfo;
use crate::theme::Theme;
use crate::ui::frame;
use crate::ui::graph;
use crate::ui::graphs::{cell_columns, halves, line_from};
use crate::ui::memory::human_bytes_compact;

/// Width of the pie container.
const PIE_WIDTH: u16 = 18;

/// Narrowest table worth placing beside the pie.
const MIN_TABLE: u16 = 22;

/// A pie needs at least two regions; one selection is just a table and graph.
fn pie_visible(count: usize) -> bool {
    count >= 2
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
    let mut title = SmallStr::<64>::new();
    match app.monitored_process() {
        Some(process) => {
            let _ = write!(title, "MON {} {}", process.pid, process.name);
        }
        None => {
            let _ = write!(title, "MONITOR");
        }
    }
    let inner = frame::render(
        f.buffer_mut(),
        area,
        title.as_str(),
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
    let multi = pie_visible(processes.len());
    let beside = inner.width >= PIE_WIDTH + 1 + MIN_TABLE;
    let table_height = (processes.len() as u16 + 1).min(inner.height);
    let buf = f.buffer_mut();

    if multi && beside {
        let chart = Rect {
            height: inner.height.min(8),
            ..inner
        };
        draw_pie(
            buf,
            Rect::new(chart.x, chart.y, PIE_WIDTH, chart.height),
            &processes,
            &colors,
            theme,
        );
        draw_table(
            buf,
            Rect {
                x: chart.x + PIE_WIDTH + 1,
                width: chart.width - PIE_WIDTH - 1,
                ..chart
            },
            &processes,
            &colors,
            theme,
        );
        let graph_area = Rect {
            y: chart.y + chart.height,
            height: inner.height - chart.height,
            ..inner
        };
        if graph_area.height >= 4 {
            draw_history(buf, graph_area, app, theme);
        }
    } else if multi {
        let pie = Rect {
            height: inner.height.min(8),
            ..inner
        };
        draw_pie(buf, pie, &processes, &colors, theme);
        if inner.height > pie.height {
            draw_table(
                buf,
                Rect {
                    y: inner.y + pie.height,
                    height: inner.height - pie.height,
                    ..inner
                },
                &processes,
                &colors,
                theme,
            );
        }
    } else {
        draw_table(
            buf,
            Rect {
                height: table_height,
                ..inner
            },
            &processes,
            &colors,
            theme,
        );
        let graph_area = Rect {
            y: inner.y + table_height,
            height: inner.height - table_height,
            ..inner
        };
        if graph_area.height >= 4 {
            draw_history(buf, graph_area, app, theme);
        }
    }
}

/// Draws the selection strip over its legend in the floppy-like frame. The
/// strip is a solid background color per process; the legend names carry the
/// same color as text.
fn draw_pie(
    buf: &mut Buffer,
    area: Rect,
    processes: &[&ProcessInfo],
    colors: &[Color],
    theme: &Theme,
) {
    let width = area.width.min(PIE_WIDTH);
    let height = area.height.min(8);
    if width < 4 || height < 3 {
        return;
    }
    let body = Style::default().fg(theme.text);
    let count = processes.len().min(4).min(width as usize);

    // Pure relative fill: CPU share across the strip, no reserved cells.
    let weights: Vec<f32> = processes
        .iter()
        .take(count)
        .map(|process| process.cpu.max(0.0))
        .collect();
    let cells = allocate(width as usize, &weights);
    let mut x = area.x;
    for (index, cells) in cells.iter().enumerate() {
        for _ in 0..*cells {
            if x >= area.x + width {
                break;
            }
            let cell = &mut buf[(x, area.y)];
            // The region is a solid color block: color the background, not
            // the glyph, and leave the cell empty.
            cell.set_symbol(" ");
            cell.set_style(Style::default().bg(colors[index]));
            x += 1;
        }
    }

    for y in 1..height {
        for x in 0..width {
            let border = y == height - 1 || x < 2 || x >= width.saturating_sub(2);
            let cell = &mut buf[(area.x + x, area.y + y)];
            if border {
                cell.set_symbol("█");
                cell.set_style(body);
            } else {
                cell.set_symbol(" ");
                cell.set_style(Style::default());
            }
        }
    }

    for (index, process) in processes.iter().take(4).enumerate() {
        let y = area.y + 2 + index as u16;
        if y >= area.y + height.saturating_sub(1) {
            break;
        }
        let x = area.x + 4;
        let room = width.saturating_sub(6) as usize;
        if room == 0 {
            continue;
        }
        let mut label = SmallStr::<24>::new();
        let _ = write!(label, "{index}");
        buf.set_stringn(x, y, label.as_str(), 1, Style::default().fg(colors[index]));
        let name: String = process.name.chars().take(room.saturating_sub(2)).collect();
        buf.set_stringn(
            x + 2,
            y,
            &name,
            room.saturating_sub(2),
            Style::default().fg(colors[index]),
        );
    }
}

/// Compact process table: rank, name, id, CPU, memory and threads.
fn draw_table(
    buf: &mut Buffer,
    area: Rect,
    processes: &[&ProcessInfo],
    colors: &[Color],
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let right = area.right();
    let (thr_w, mem_w, cpu_w, pid_w, gap) = (4u16, 7u16, 4u16, 6u16, 1u16);
    let thr_x = right.saturating_sub(thr_w);
    let mem_x = thr_x.saturating_sub(gap + mem_w);
    let cpu_x = mem_x.saturating_sub(gap + cpu_w);
    let pid_x = cpu_x.saturating_sub(gap + pid_w);
    let name_x = area.x + 2;
    let name_w = pid_x.saturating_sub(name_x + 1) as usize;
    let detailed = name_w >= 4;

    let header_style = Style::default().fg(theme.dim);
    let mut y = area.y;
    if area.height >= 2 {
        if detailed {
            buf.set_stringn(name_x, y, "NAME", name_w, header_style);
            buf.set_stringn(pid_x, y, "PID", pid_w as usize, header_style);
            buf.set_stringn(cpu_x, y, "CPU", cpu_w as usize, header_style);
            buf.set_stringn(mem_x, y, "MEM", mem_w as usize, header_style);
            buf.set_stringn(thr_x, y, "THR", thr_w as usize, header_style);
        } else {
            buf.set_stringn(
                name_x,
                y,
                "NAME",
                area.width.saturating_sub(2) as usize,
                header_style,
            );
        }
        y += 1;
    }

    let index_style = Style::default().fg(theme.background).bg(theme.text);
    let value_style = Style::default().fg(theme.muted);
    for (index, process) in processes.iter().enumerate() {
        if y >= area.bottom() {
            break;
        }
        let mut rank = SmallStr::<4>::new();
        let _ = write!(rank, "{index}");
        buf.set_string(area.x, y, rank.as_str(), index_style);

        if !detailed {
            buf.set_stringn(
                name_x,
                y,
                &process.name,
                area.width.saturating_sub(2) as usize,
                Style::default().fg(colors[index]),
            );
            y += 1;
            continue;
        }

        buf.set_stringn(
            name_x,
            y,
            &process.name,
            name_w,
            Style::default().fg(colors[index]),
        );
        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>width$}", process.pid, width = pid_w as usize);
        buf.set_stringn(pid_x, y, value.as_str(), pid_w as usize, value_style);

        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>3.0}%", process.cpu);
        buf.set_stringn(cpu_x, y, value.as_str(), cpu_w as usize, value_style);

        let memory = human_bytes_compact(process.memory);
        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{memory:>width$}", width = mem_w as usize);
        buf.set_stringn(mem_x, y, value.as_str(), mem_w as usize, value_style);

        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>3}t", process.threads);
        buf.set_stringn(thr_x, y, value.as_str(), thr_w as usize, value_style);
        y += 1;
    }
}

/// Mirrored CPU/RAM history for the first selected process.
fn draw_history(buf: &mut Buffer, area: Rect, app: &App, theme: &Theme) {
    let history = app.history();
    let style = app.graph_style();
    let cpu_max = (history.process_cpu_range().max / 100.0).max(0.01);
    let ram_max = history.process_ram_range().max.max(1.0);
    let (top, bottom) = halves(area);

    let cpu_columns = cell_columns(&history.proc_cpu, top, style);
    graph::render_ranged(
        buf,
        top,
        &[line_from(&cpu_columns, theme.accent, theme)],
        0.0,
        cpu_max,
        style,
        false,
    );
    let ram_columns = cell_columns(&history.proc_ram, bottom, style);
    graph::render_ranged(
        buf,
        bottom,
        &[line_from(&ram_columns, theme.secondary, theme)],
        0.0,
        ram_max,
        style,
        true,
    );

    let mut cpu_label = SmallStr::<16>::new();
    let _ = write!(cpu_label, "CPU {:.0}%", cpu_max * 100.0);
    let _ = buf.set_stringn(
        top.x,
        top.y,
        cpu_label.as_str(),
        top.width as usize,
        Style::default().fg(theme.muted),
    );
    let mut ram_label = SmallStr::<16>::new();
    let _ = write!(ram_label, "RAM {}", human_bytes_compact(ram_max as u64));
    if bottom.height > 0 {
        let _ = buf.set_stringn(
            bottom.x,
            bottom.bottom() - 1,
            ram_label.as_str(),
            bottom.width as usize,
            Style::default().fg(theme.muted),
        );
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
    fn single_selection_renders_no_pie() {
        let mut app = app(vec![process(42, "alpha", 25.0)]);
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(app.monitor_open());

        let text = screen(&app, 80, 24);
        assert!(text.contains("MON 42 alpha"), "{text}");
        assert!(text.contains("NAME"), "{text}");
        assert!(text.contains("PID"), "{text}");
        assert!(text.contains("CPU"), "{text}");
        assert!(text.contains("MEM"), "{text}");
        assert!(text.contains("THR"), "{text}");
        assert!(!pie_visible(1), "one selection has no pie");
        assert!(pie_visible(2));
    }

    #[test]
    fn marked_processes_fill_the_pie_in_selection_order() {
        let mut app = app(vec![
            process(1, "first", 60.0),
            process(2, "second", 20.0),
            process(3, "third", 15.0),
        ]);
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        // Mark rows in a deliberate order from the monitor panel.
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        app.handle_key(ratatui::crossterm::event::KeyCode::Down);
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        assert_eq!(app.process_marks().len(), 2);

        let text = screen(&app, 80, 24);
        // The legend and table follow mark order.
        let first = text.find("first").expect("first name");
        let second = text.find("second").expect("second name");
        assert!(first < second, "selection order lost: {text}");
    }

    #[test]
    fn strip_regions_use_background_colors_not_glyphs() {
        let theme = &crate::theme::THEMES[0];
        let a = process(1, "first", 60.0);
        let b = process(2, "second", 20.0);
        let colors = selection_colors(&[&a, &b], theme);
        let mut buf = Buffer::empty(Rect::new(0, 0, 18, 8));
        draw_pie(&mut buf, Rect::new(0, 0, 18, 8), &[&a, &b], &colors, theme);

        for x in 0..18 {
            assert_eq!(buf[(x, 0)].symbol(), " ", "no text in the strip");
        }
        assert_eq!(buf[(0, 0)].bg, colors[0]);
        assert_eq!(buf[(17, 0)].bg, colors[1]);
        let distinct: std::collections::BTreeSet<_> =
            (0..18).map(|x| format!("{:?}", buf[(x, 0)].bg)).collect();
        assert_eq!(distinct.len(), 2, "one solid region per process");
    }

    #[test]
    fn empty_selection_does_not_open_the_container() {
        let mut app = app(Vec::new());
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(!app.monitor_open());
    }
}
