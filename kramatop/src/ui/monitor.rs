//! Selected-process monitor: a floating container with a mirrored graph.
//!
//! The upper half shows the process's CPU usage and the lower half its
//! resident memory, matching the CPU graph's split style.

use core::fmt::Write as _;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::{Clear, Widget};

use crate::app::App;
use crate::fmt::SmallStr;
use crate::theme::Theme;
use crate::ui::frame;
use crate::ui::graph;
use crate::ui::graphs::{cell_columns, halves, last, line_from};
use crate::ui::memory::human_bytes_compact;

/// Monitor overlay placed inside the process panel.
pub fn overlay_rect(area: Rect) -> Rect {
    if area.width < 12 || area.height < 5 {
        return Rect::default();
    }
    let width = (area.width * 3 / 4).clamp(20, 64).min(area.width);
    let height = (area.height * 2 / 3).clamp(5, 14).min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if !app.monitor_open() {
        return;
    }
    let rect = overlay_rect(area);
    if rect.width < 10 || rect.height < 4 {
        return;
    }
    Clear.render(rect, f.buffer_mut());

    let Some(process) = app.monitored_process() else {
        let inner = frame::render(f.buffer_mut(), rect, "MONITOR", true, 1.0, &[], theme);
        draw_message(f.buffer_mut(), inner, "no process selected", theme);
        return;
    };
    let mut title = SmallStr::<64>::new();
    let _ = write!(title, "MON {} {}", process.pid, process.name);
    let inner = frame::render(f.buffer_mut(), rect, title.as_str(), true, 1.0, &[], theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let history = app.history();
    let style = app.graph_style();
    let buf = f.buffer_mut();
    let show_values = inner.height >= 3;
    let graph_area = Rect {
        height: inner.height.saturating_sub(u16::from(show_values)),
        ..inner
    };

    if graph_area.height >= 4 {
        // Mirror the CPU graph: usage grows up from the midline, memory
        // hangs down from it.
        let cpu_max = (history.process_cpu_range().max / 100.0).max(0.01);
        let ram_max = history.process_ram_range().max.max(1.0);
        let (top, bottom) = halves(graph_area);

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

    if show_values {
        let mut values = SmallStr::<64>::new();
        let _ = write!(
            values,
            "CPU {:.0}%  RAM {}",
            last(&history.proc_cpu) * 100.0,
            human_bytes_compact(process.memory)
        );
        let _ = buf.set_stringn(
            inner.x,
            inner.bottom() - 1,
            values.as_str(),
            inner.width as usize,
            Style::default().fg(theme.text),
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
    use crate::metrics::{Metrics, ProcessInfo, SystemSnapshot};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    struct Fixed(SystemSnapshot);

    impl Metrics for Fixed {
        fn sample(&mut self) -> SystemSnapshot {
            self.0.clone()
        }
    }

    fn process(pid: u32, name: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.into(),
            cpu: 25.0,
            memory: 128 * 1024 * 1024,
            state: 'R',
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

    #[test]
    fn overlay_stays_inside_and_centered() {
        let area = Rect::new(0, 0, 80, 24);
        let rect = overlay_rect(area);
        assert!(rect.width > 0 && rect.height > 0);
        assert!(rect.x >= area.x && rect.right() <= area.right());
        assert!(rect.y >= area.y && rect.bottom() <= area.bottom());
        assert_eq!(rect.x, area.x + (area.width - rect.width) / 2);
        assert_eq!(rect.y, area.y + (area.height - rect.height) / 2);
        // Too small to host the container.
        assert_eq!(overlay_rect(Rect::new(0, 0, 8, 4)), Rect::default());
    }

    #[test]
    fn renders_cpu_and_ram_halves_for_the_selected_process() {
        let mut app = app(vec![process(42, "alpha")]);
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        assert!(app.monitor_open());

        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("MON 42 alpha"), "{text}");
        assert!(text.contains("CPU"), "{text}");
        assert!(text.contains("RAM"), "{text}");
    }

    #[test]
    fn empty_selection_shows_a_message() {
        let mut app = app(Vec::new());
        app.resize(Rect::new(0, 0, 80, 24));
        app.handle_key(ratatui::crossterm::event::KeyCode::Enter);
        // Nothing to monitor: the container does not open.
        assert!(!app.monitor_open());
    }
}
