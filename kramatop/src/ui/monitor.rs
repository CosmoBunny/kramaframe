//! Selected-process monitor: its own panel with a selection pie and a table.
//!
//! The pie is a stacked strip over a legend, ordered by selection, with one
//! glyph per rank (`█`, `%`, `&`, `*`). Beside it a compact table lists each
//! process with its id, CPU, memory and thread count. When the panel is tall
//! enough, a mirrored CPU/RAM graph of the first selection fills the rest.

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

/// Low to high rank glyphs used by the pie and its legend.
const RANK_GLYPHS: [&str; 4] = ["█", "%", "&", "*"];

/// Width of the pie/legend container.
const PIE_WIDTH: u16 = 18;

/// Narrowest table worth placing beside the pie.
const MIN_TABLE: u16 = 22;

/// Rank color, matching the glyph order.
fn rank_color(index: usize, theme: &Theme) -> Color {
    match index {
        0 => theme.accent,
        1 => theme.secondary,
        2 => theme.text,
        _ => theme.muted,
    }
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

    let beside = inner.width >= PIE_WIDTH + 1 + MIN_TABLE;
    let pie_height = (processes.len() as u16 + 4).clamp(5, 8);
    let chart_height = pie_height.min(inner.height);
    let chart = Rect {
        height: chart_height,
        ..inner
    };
    let buf = f.buffer_mut();
    if beside {
        draw_pie(
            buf,
            Rect::new(chart.x, chart.y, PIE_WIDTH, chart.height),
            &processes,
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
            theme,
        );
    } else {
        draw_pie(buf, chart, &processes, theme);
    }

    let graph_area = Rect {
        y: inner.y + chart_height,
        height: inner.height - chart_height,
        ..inner
    };
    if beside && graph_area.height >= 4 {
        draw_history(buf, graph_area, app, processes[0], theme);
    } else if !beside && inner.height > chart_height {
        draw_table(
            buf,
            Rect {
                y: inner.y + chart_height,
                height: inner.height - chart_height,
                ..inner
            },
            &processes,
            theme,
        );
    }
}

/// Draws the stacked selection strip, the legend and the floppy-like frame.
fn draw_pie(buf: &mut Buffer, area: Rect, processes: &[&ProcessInfo], theme: &Theme) {
    let width = area.width.min(PIE_WIDTH);
    let height = area.height.min(8);
    if width < 4 || height < 3 {
        return;
    }
    let body = Style::default().fg(theme.text);
    let free = Style::default().bg(theme.surface);
    let count = processes.len().min(4).min(width as usize);

    // One cell per process first, then hand the rest out by CPU share so a
    // selected process never disappears from the strip.
    let weights: Vec<f32> = processes
        .iter()
        .take(count)
        .map(|process| process.cpu.max(0.0))
        .collect();
    let total: f32 = weights.iter().sum();
    let shares: Vec<f32> = if total > 0.0 {
        weights.iter().map(|weight| weight / total).collect()
    } else {
        vec![1.0 / count as f32; count]
    };
    let mut cells = vec![1usize; count];
    for _ in 0..(width as usize).saturating_sub(count) {
        let next = (0..count)
            .max_by(|a, b| {
                let score = |index: usize| shares[index] - cells[index] as f32 / f32::from(width);
                score(*a).total_cmp(&score(*b))
            })
            .unwrap_or(0);
        cells[next] += 1;
    }
    let mut x = area.x;
    for (index, cells) in cells.iter().enumerate() {
        for _ in 0..*cells {
            if x >= area.x + width {
                break;
            }
            let cell = &mut buf[(x, area.y)];
            cell.set_symbol(RANK_GLYPHS[index]);
            cell.set_style(Style::default().fg(rank_color(index, theme)));
            x += 1;
        }
    }

    for y in 1..height {
        for x in 0..width {
            let (symbol, style) = if y == height - 1 {
                if x < 10 { ("█", body) } else { (" ", free) }
            } else if x < 2 {
                ("█", body)
            } else if x >= width.saturating_sub(2) {
                (" ", free)
            } else {
                (" ", Style::default())
            };
            let cell = &mut buf[(area.x + x, area.y + y)];
            cell.set_symbol(symbol);
            cell.set_style(style);
        }
    }

    for (index, process) in processes.iter().take(4).enumerate() {
        let y = area.y + 2 + index as u16;
        if y >= area.y + height.saturating_sub(1) {
            break;
        }
        let x = area.x + 5;
        let room = width.saturating_sub(7) as usize;
        if room == 0 {
            continue;
        }
        let mut label = SmallStr::<24>::new();
        let _ = write!(label, "{index}");
        buf.set_stringn(x, y, label.as_str(), 1, Style::default().fg(theme.muted));
        let name: String = process.name.chars().take(room.saturating_sub(2)).collect();
        buf.set_stringn(
            x + 2,
            y,
            &name,
            room.saturating_sub(2),
            Style::default().fg(rank_color(index, theme)),
        );
    }
}

/// Compact process table: rank, name, id, CPU, memory and threads.
fn draw_table(buf: &mut Buffer, area: Rect, processes: &[&ProcessInfo], theme: &Theme) {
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
                Style::default().fg(rank_color(index, theme)),
            );
            y += 1;
            continue;
        }

        buf.set_stringn(
            name_x,
            y,
            &process.name,
            name_w,
            Style::default().fg(rank_color(index, theme)),
        );
        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>width$}", process.pid, width = pid_w as usize);
        buf.set_stringn(pid_x, y, value.as_str(), pid_w as usize, value_style);

        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>3.0}%", process.cpu);
        buf.set_stringn(cpu_x, y, value.as_str(), cpu_w as usize, value_style);

        let memory = human_bytes_compact(process.memory);
        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>width$}", memory, width = mem_w as usize);
        buf.set_stringn(mem_x, y, value.as_str(), mem_w as usize, value_style);

        let mut value = SmallStr::<16>::new();
        let _ = write!(value, "{:>3}t", process.threads);
        buf.set_stringn(thr_x, y, value.as_str(), thr_w as usize, value_style);
        y += 1;
    }
}

/// Mirrored CPU/RAM history for the first selected process.
fn draw_history(buf: &mut Buffer, area: Rect, app: &App, _process: &ProcessInfo, theme: &Theme) {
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

    fn screen(app: &App, width: u16, height: u16) -> String {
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
    fn renders_the_selection_pie_and_table_for_the_cursor_process() {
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
        assert!(text.contains('█'), "pie glyph missing: {text}");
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
        // Mark rows in a deliberate order from the process table.
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        app.handle_key(ratatui::crossterm::event::KeyCode::Down);
        app.handle_key(ratatui::crossterm::event::KeyCode::Char(' '));
        assert_eq!(app.process_marks().len(), 2);
        let text = screen(&app, 80, 24);
        assert!(text.contains('█'), "{text}");
        assert!(text.contains('%'), "second rank glyph missing: {text}");
        // Legend names follow the mark order.
        let first = text.find("first").expect("first name");
        let second = text.find("second").expect("second name");
        assert!(first < second, "selection order lost: {text}");
    }

    #[test]
    fn empty_selection_does_not_open_the_container() {
        let mut app = app(Vec::new());
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(!app.monitor_open());
    }
}
