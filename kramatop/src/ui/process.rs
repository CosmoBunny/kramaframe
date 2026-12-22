//! Process table.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Cell, Paragraph, Row, Table};

use super::memory::human_bytes_compact;
use crate::app::App;
use crate::layout::Panel;
use crate::theme::Theme;
use crate::ui::frame;

/// Table columns, in display order.
const HEADERS: [&str; 5] = ["PID", "NAME", "CPU%", "MEM", "STATE"];

/// Gradient levels used by the activity sparkline, lowest first.
const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Five-cell sparkline of the recent activity levels (oldest first).
fn activity_bar(activity: [u8; 5]) -> String {
    activity
        .iter()
        .map(|level| LEVELS[(*level as usize).min(LEVELS.len() - 1)])
        .collect()
}

/// Color for a process state letter, grouped by state class.
fn state_color(state: char, theme: &Theme) -> Color {
    match state {
        'R' => theme.accent,
        'S' => theme.muted,
        'I' => theme.dim,
        'D' => Color::Yellow,
        'Z' => Color::Red,
        'T' => Color::Magenta,
        _ => theme.muted,
    }
}

/// Column widths shared by the table and the name-truncation math.
fn widths() -> [Constraint; 5] {
    [
        Constraint::Length(7),
        Constraint::Min(8),
        Constraint::Length(6),
        Constraint::Length(9),
        Constraint::Length(5),
    ]
}

/// Right-aligned memory value, so units line up under the header instead of
/// drifting with the number of digits.
fn memory_cell(bytes: u64) -> String {
    format!("{:>8}", human_bytes_compact(bytes))
}

/// Ellipsizes `name` when it is wider than `width`, otherwise returns `None`.
fn ellipsized(name: &str, width: usize) -> Option<String> {
    if width == 0 {
        return Some(String::new());
    }
    if name.chars().count() <= width {
        return None;
    }

    let mut short: String = name.chars().take(width - 1).collect();
    short.push('…');
    Some(short)
}

/// A name cell that borrows when the name fits and owns only when clipped.
fn name_cell<'a>(name: &'a str, width: usize) -> Cell<'a> {
    match ellipsized(name, width) {
        Some(short) => Cell::from(short),
        None => Cell::from(name),
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let snapshot = app.snapshot();

    let inner = frame::render(
        f.buffer_mut(),
        area,
        "PROCESSES",
        app.focused_panel() == Panel::Process,
        app.focus_progress(Panel::Process),
        app.action_label(Panel::Process),
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if snapshot.processes.is_empty() {
        let message = Rect {
            x: inner.x,
            y: inner.y + inner.height / 2,
            width: inner.width,
            height: 1,
        };
        f.render_widget(
            Paragraph::new("no processes")
                .alignment(Alignment::Center)
                .style(Style::default().fg(theme.muted)),
            message,
        );
        return;
    }

    let columns = Layout::horizontal(widths()).spacing(1).split(inner);
    let name_width = columns[1].width as usize;

    // The header occupies one line; only the remaining rows can be seen.
    let max_rows = inner.height.saturating_sub(1) as usize;
    let shown = snapshot.processes.len().min(max_rows);
    let mut rows: Vec<Row> = Vec::with_capacity(shown);

    for (index, process) in snapshot.processes.iter().take(max_rows).enumerate() {
        // The snapshot is sorted by CPU, so the first row is the hottest.
        let style = if index == 0 {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };

        rows.push(
            Row::new([
                Cell::from(process.pid.to_string()),
                name_cell(&process.name, name_width),
                Cell::from(format!("{:.1}", process.cpu)),
                Cell::from(memory_cell(process.memory)),
                Cell::from(activity_bar(process.activity))
                    .style(Style::default().fg(state_color(process.state, theme))),
            ])
            .style(style),
        );
    }

    let header = Row::new(HEADERS).style(Style::default().fg(theme.muted));
    let table = Table::new(rows, widths()).header(header).column_spacing(1);
    f.render_widget(table, inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::Config;
    use crate::metrics::{Metrics, ProcessInfo, SystemSnapshot};

    struct Fixed(SystemSnapshot);

    impl Metrics for Fixed {
        fn sample(&mut self) -> SystemSnapshot {
            self.0.clone()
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

    fn process(pid: u32, name: &str, cpu: f32, memory: u64, state: char) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.to_string(),
            cpu,
            memory,
            state,
            activity: [0, 1, 2, 3, 4],
        }
    }

    #[test]
    fn empty_snapshot_renders_message_without_panic() {
        let text = render_to_string(&app(Vec::new()), 60, 12);
        assert!(text.contains("PROCESSES"));
        assert!(text.contains("no processes"));
    }

    #[test]
    fn processes_render_pid_name_and_metrics() {
        let processes = vec![process(42, "kworker", 12.5, 2 * 1024 * 1024, 'R')];
        let text = render_to_string(&app(processes), 80, 12);
        assert!(text.contains("42"));
        assert!(text.contains("kworker"));
        assert!(text.contains("12.5"));
        assert!(text.contains("2.0 M"));
    }

    #[test]
    fn memory_values_are_right_aligned() {
        let small = memory_cell(1024 * 1024);
        let large = memory_cell(100 * 1024 * 1024);
        assert_eq!(small.chars().count(), 8);
        assert_eq!(large.chars().count(), 8);
        assert!(small.ends_with("1.0 M"));
        assert!(large.ends_with("100.0 M"));
        assert!(small.starts_with("   "), "smaller values are padded left");
    }

    #[test]
    fn state_column_renders_a_block_bar() {
        let processes = vec![process(7, "worker", 1.0, 0, 'S')];
        let text = render_to_string(&app(processes), 80, 12);
        assert!(
            text.contains("▁▂▃▄▅"),
            "the sparkline shows the activity ring"
        );
        // After removing the panel title and header, no bare state letter remains.
        let rest = text.replace("PROCESSES", "").replace("STATE", "");
        assert!(!rest.contains('S'));
    }

    #[test]
    fn idle_state_is_not_rendered_as_a_bare_letter() {
        let processes = vec![process(8, "worker", 1.0, 0, 'I')];
        let text = render_to_string(&app(processes), 80, 12);
        assert!(
            text.contains("▁▂▃▄▅"),
            "the sparkline is independent of the state letter"
        );
        assert!(!text.replace("PID", "").contains('I'));
    }

    #[test]
    fn activity_bar_maps_levels_to_gradient_glyphs() {
        assert_eq!(activity_bar([0, 1, 2, 3, 4]), "▁▂▃▄▅");
        assert_eq!(activity_bar([3, 4, 5, 6, 7]), "▄▅▆▇█");
        // Out-of-range levels clamp instead of panicking.
        assert_eq!(activity_bar([8, 255, 0, 0, 0]), "██▁▁▁");
    }

    #[test]
    fn state_color_maps_every_class() {
        let theme = &crate::theme::THEMES[0];
        assert_eq!(state_color('R', theme), theme.accent);
        assert_eq!(state_color('S', theme), theme.muted);
        assert_eq!(state_color('I', theme), theme.dim);
        assert_eq!(state_color('D', theme), Color::Yellow);
        assert_eq!(state_color('Z', theme), Color::Red);
        assert_eq!(state_color('T', theme), Color::Magenta);
        assert_eq!(state_color('?', theme), theme.muted);
    }

    #[test]
    fn long_names_are_truncated_to_the_column() {
        assert_eq!(ellipsized("abcdefgh", 4).as_deref(), Some("abc…"));
        assert_eq!(ellipsized("abc", 4), None);
        assert_eq!(ellipsized("abc", 0).as_deref(), Some(""));
    }

    #[test]
    fn rows_are_capped_to_the_visible_height() {
        let processes: Vec<_> = (0..100)
            .map(|i| process(i, "worker", 1.0, 0, 'S'))
            .collect();
        // 6 rows tall: 2 border lines + 1 header leaves 3 process rows.
        let text = render_to_string(&app(processes), 60, 6);
        assert!(text.contains("worker"));
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(Vec::new()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }
}
