//! Process table.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Cell, Paragraph, Row, Table};

use super::memory::human_bytes_compact;
use crate::app::App;
use crate::layout::Panel;
use crate::theme::{Theme, blend};
use crate::ui::frame;

/// Table columns, in display order.
const HEADERS: [&str; 5] = ["PID", "NAME", "CPU%", "MEM", "STATE"];

/// Gradient levels used by the activity sparkline, lowest first.
const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Fractional blocks for the soft leading edge of the search wipe.
const EDGE_STEPS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

/// Search field width, matching the wipe art (`▏` plus 20 cells).
const SEARCH_WIDTH: u16 = 21;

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
        Constraint::Length(6),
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

    // A committed filter stays visible on the bottom border while the search
    // field is closed, so the table can be navigated among the results.
    let footer = (!app.search_open() && !app.search_query().is_empty())
        .then(|| format!("filter: {}", app.search_query()));
    let inner = frame::render_full(
        f.buffer_mut(),
        area,
        "PROCESSES",
        app.focused_panel() == Panel::Process,
        app.focus_progress(Panel::Process),
        footer.as_deref(),
        &[],
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let processes = app.visible_processes();
    if processes.is_empty() {
        let message = Rect {
            x: inner.x,
            y: inner.y + inner.height / 2,
            width: inner.width,
            height: 1,
        };
        let text = if app.search_query().is_empty() {
            "no processes"
        } else {
            "no matches"
        };
        f.render_widget(
            Paragraph::new(text)
                .alignment(Alignment::Center)
                .style(Style::default().fg(theme.muted)),
            message,
        );
        render_search(f.buffer_mut(), inner, app, theme);
        return;
    }

    // The header occupies one line; only the remaining rows can be seen.
    let max_rows = inner.height.saturating_sub(1) as usize;
    let cursor = app.process_cursor();
    // Keep the cursor on screen without a separate scroll state.
    let offset = cursor.saturating_sub(max_rows.saturating_sub(1));
    let scrollbar = processes.len() > max_rows && inner.width >= 2;
    let columns = Layout::horizontal(widths()).spacing(1).split(inner);
    let name_width = columns[1].width as usize;
    let shown = processes.len().saturating_sub(offset).min(max_rows);
    let mut rows: Vec<Row> = Vec::with_capacity(shown);
    let marks = app.process_marks();

    for (index, process) in processes.iter().enumerate().skip(offset).take(max_rows) {
        let style = if index == cursor {
            Style::default()
                .fg(theme.background)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else if marks.contains(&process.pid) {
            Style::default()
                .fg(theme.text)
                .bg(blend(theme.surface, theme.accent, 0.25))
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

    let (sort, desc) = app.process_sort();
    let header = Row::new(HEADERS.iter().enumerate().map(|(index, label)| {
        if index == sort.index() {
            let arrow = if desc { "▼" } else { "▲" };
            Cell::from(format!("{label}{arrow}")).style(
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Cell::from(*label).style(Style::default().fg(theme.muted))
        }
    }));
    let table = Table::new(rows, widths()).header(header).column_spacing(1);
    f.render_widget(table, inner);
    if scrollbar {
        render_scrollbar(f.buffer_mut(), inner, processes.len(), offset, theme);
    }

    render_search(f.buffer_mut(), inner, app, theme);
}

/// Replaces the panel's right border with a scrollbar: a `║` track with a
/// solid `█` thumb sized and placed by the visible window. The header row is
/// part of the track, so the thumb starts at the top-right corner cell.
fn render_scrollbar(buf: &mut Buffer, inner: Rect, total: usize, offset: usize, theme: &Theme) {
    let rows = inner.height as usize;
    if rows == 0 {
        return;
    }
    let x = inner.right();
    let track_style = Style::default().fg(theme.muted);
    let thumb_style = Style::default().fg(theme.text);
    let thumb_len = ((rows * rows) / total.max(1)).clamp(1, rows);
    let max_scroll = total.saturating_sub(rows.saturating_sub(1)).max(1);
    let max_thumb = rows.saturating_sub(thumb_len);
    // Round to the nearest row so a short thumb starts moving immediately.
    let thumb_top = (offset.min(max_scroll) * max_thumb + max_scroll / 2) / max_scroll;
    for row in 0..rows {
        let y = inner.y + row as u16;
        if y >= inner.bottom() {
            break;
        }
        let thumb = row >= thumb_top && row < thumb_top + thumb_len;
        let cell = &mut buf[(x, y)];
        cell.set_symbol(if thumb { "█" } else { "║" });
        cell.set_style(if thumb { thumb_style } else { track_style });
    }
}

/// Draws the one-line search field on the panel's last inner row. The fill
/// wipes from right to left behind a fractional block edge; once revealed the
/// query fades in with an inverted block cursor at its editable position.
fn render_search(buf: &mut Buffer, inner: Rect, app: &App, theme: &Theme) {
    let progress = app.search_progress();
    if !app.search_open() && progress <= 0.001 {
        return;
    }
    let width = inner.width.min(SEARCH_WIDTH);
    if width == 0 {
        return;
    }
    let rect = Rect::new(inner.right() - width, inner.bottom() - 1, width, 1);
    // The wipe takes the first 60% of the transition; the text then fades in
    // over the remainder. At the default 60 fps this is about 30 frames, so
    // the edge moves a couple of cells per frame instead of jumping.
    let wipe = (progress / 0.6).clamp(0.0, 1.0);
    let alpha = ((progress - 0.6) / 0.4).clamp(0.0, 1.0);

    if wipe >= 0.999 {
        for x in rect.x..rect.right() {
            let cell = &mut buf[(x, rect.y)];
            cell.set_symbol(" ");
            cell.set_style(Style::default().bg(theme.surface));
        }
        buf[(rect.x, rect.y)].set_symbol("▏");
        buf[(rect.x, rect.y)].set_style(Style::default().fg(theme.text).bg(theme.surface));

        let max = width.saturating_sub(1) as usize;
        if max == 0 {
            return;
        }
        let chars: Vec<char> = app.search_query().chars().collect();
        let cursor = app.search_cursor().min(chars.len());
        // The line cursor is its own cell inserted at the caret, so the
        // character under it stays visible and shifts one cell right.
        let mut display: Vec<char> = Vec::with_capacity(chars.len() + 1);
        display.extend_from_slice(&chars[..cursor]);
        display.push('│');
        display.extend_from_slice(&chars[cursor..]);
        // Scroll just enough to keep the caret inside the container.
        let scroll = (cursor + 1).saturating_sub(max);
        let text_style = Style::default()
            .fg(blend(theme.surface, theme.text, alpha))
            .bg(theme.surface);
        for (offset, ch) in display.iter().skip(scroll).take(max).enumerate() {
            let cell = &mut buf[(rect.x + 1 + offset as u16, rect.y)];
            cell.set_symbol(&ch.to_string());
            let caret = scroll + offset == cursor;
            cell.set_style(if caret {
                Style::default()
                    .fg(blend(theme.surface, theme.text, alpha))
                    .bg(theme.surface)
            } else {
                text_style
            });
        }
        return;
    }

    let revealed = wipe * f32::from(width);
    let filled = revealed.floor() as u16;
    let start = rect.right().saturating_sub(filled);
    for x in start..rect.right() {
        let cell = &mut buf[(x, rect.y)];
        cell.set_symbol(" ");
        cell.set_style(Style::default().bg(theme.surface));
    }
    if filled > 0 {
        let edge = rect.right() - filled;
        let fraction = revealed.fract();
        let step = if fraction <= 0.001 {
            EDGE_STEPS.len() - 1
        } else {
            ((fraction * EDGE_STEPS.len() as f32).ceil() as usize).clamp(1, EDGE_STEPS.len()) - 1
        };
        let cell = &mut buf[(edge, rect.y)];
        cell.set_symbol(&EDGE_STEPS[step].to_string());
        cell.set_style(Style::default().fg(theme.text).bg(theme.surface));
    }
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
            threads: 1,
            exe: format!("/usr/bin/{name}"),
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
    fn header_marks_the_active_sort_column_and_direction() {
        let processes = vec![
            process(1, "alpha", 2.0, 10, 'R'),
            process(2, "beta", 1.0, 20, 'S'),
        ];
        let mut app = app(processes);
        let text = render_to_string(&app, 80, 12);
        assert!(text.contains("CPU%▼"), "default CPU sort is descending");

        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('p'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        let text = render_to_string(&app, 80, 12);
        assert!(text.contains("PID▲"), "PID sort is ascending");
        assert!(!text.contains("CPU%▼"));
    }

    #[test]
    fn marked_rows_keep_their_tint_after_the_cursor_moves_away() {
        let processes = vec![
            process(1, "alpha", 2.0, 10, 'R'),
            process(2, "beta", 1.0, 20, 'S'),
        ];
        let mut app = app(processes);
        app.resize(Rect::new(0, 0, 80, 12));
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Down,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char(' '),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Up,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));

        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let buf = terminal.backend().buffer();
        let theme = &crate::theme::THEMES[0];
        // Rows sit under the header: cursor is row 0, the marked row is 1.
        assert_eq!(buf[(2, 2)].bg, theme.accent);
        assert_eq!(buf[(2, 3)].bg, blend(theme.surface, theme.accent, 0.25));
        assert_eq!(buf[(2, 3)].fg, theme.text);
    }

    #[test]
    fn search_reveals_text_with_a_line_cursor() {
        let processes = vec![process(1, "alpha", 1.0, 10, 'R')];
        let mut app = app(processes);
        app.resize(Rect::new(0, 0, 80, 12));
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('f'),
            ratatui::crossterm::event::KeyModifiers::ALT,
        ));
        for _ in 0..40 {
            app.tick(std::time::Duration::from_millis(16));
        }
        let text = render_to_string(&app, 80, 12);
        assert!(text.contains('▏'), "finished wipe keeps the left edge");
        assert!(text.contains('│'), "empty query shows the line cursor");
        assert!(!text.contains('_'), "no underline placeholder");
        assert!(text.contains("alpha"), "the table keeps rendering");

        // Type into the open field, then move the caret left one cell.
        for ch in "alp".chars() {
            app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
                ratatui::crossterm::event::KeyCode::Char(ch),
                ratatui::crossterm::event::KeyModifiers::NONE,
            ));
        }
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Left,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));

        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let buf = terminal.backend().buffer();
        let theme = &crate::theme::THEMES[0];
        // Search row: edge at x 58, content from x 59. With the caret after
        // "al" the display is "al│p".
        assert_eq!(buf[(58, 10)].symbol(), "▏");
        assert_eq!(buf[(59, 10)].symbol(), "a");
        assert_eq!(buf[(60, 10)].symbol(), "l");
        assert_eq!(buf[(61, 10)].symbol(), "│", "line cursor at the caret");
        assert_eq!(buf[(62, 10)].symbol(), "p", "text after the caret shifts");
        assert_eq!(buf[(61, 10)].fg, theme.text);
        assert_eq!(buf[(61, 10)].bg, theme.surface, "no inverted block");
        assert!(
            !buf[(59, 10)].modifier.contains(Modifier::UNDERLINED),
            "text is no longer underlined"
        );
    }

    #[test]
    fn committing_the_search_bar_keeps_the_filter_for_selection() {
        let processes = vec![
            process(1, "alpha", 2.0, 10, 'R'),
            process(2, "beta", 1.0, 20, 'S'),
        ];
        let mut app = app(processes);
        app.resize(Rect::new(0, 0, 80, 12));
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('f'),
            ratatui::crossterm::event::KeyModifiers::ALT,
        ));
        for ch in "alp".chars() {
            app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
                ratatui::crossterm::event::KeyCode::Char(ch),
                ratatui::crossterm::event::KeyModifiers::NONE,
            ));
        }
        assert!(render_to_string(&app, 80, 12).contains("alpha"));
        assert!(!render_to_string(&app, 80, 12).contains("beta"));

        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(app.search_query(), "alp");
        let text = render_to_string(&app, 80, 12);
        assert!(text.contains("alpha"));
        assert!(!text.contains("beta"), "the filter is still applied");
        assert!(text.contains("filter: alp"), "the filter is shown:\n{text}");

        // `f` reopens with the query intact; Enter commits it again.
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('f'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert!(app.search_open());
        assert_eq!(app.search_query(), "alp");
        app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert!(!app.search_open());
        assert_eq!(app.search_query(), "alp");
    }

    #[test]
    fn scrollbar_uses_the_right_border_and_tracks_the_window() {
        let processes: Vec<ProcessInfo> = (0..20)
            .map(|index| process(index + 1, "worker", 1.0, 1000, 'S'))
            .collect();
        let mut app = app(processes);
        app.resize(Rect::new(0, 0, 80, 12));
        // 12-row panel: the right border column is x = 79.
        let bar_x = 79;
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let buf = terminal.backend().buffer();
        // Track spans the inner rows; the thumb starts at the header row.
        assert_eq!(buf[(bar_x, 1)].symbol(), "█", "thumb starts at the top");
        assert_eq!(buf[(bar_x, 6)].symbol(), "║", "track below the thumb");
        // The table reaches the border with no extra scrollbar column.
        assert_eq!(buf[(bar_x - 1, 1)].symbol(), " ");

        // Move the cursor to the bottom; the thumb reaches the last row.
        for _ in 0..30 {
            app.handle_key_event(ratatui::crossterm::event::KeyEvent::new(
                ratatui::crossterm::event::KeyCode::Down,
                ratatui::crossterm::event::KeyModifiers::NONE,
            ));
        }
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let buf = terminal.backend().buffer();
        assert_eq!(buf[(bar_x, 10)].symbol(), "█", "thumb reaches the bottom");
        assert_eq!(buf[(bar_x, 1)].symbol(), "║", "track fills the top");
    }

    #[test]
    fn short_table_keeps_the_plain_right_border() {
        let processes = vec![process(1, "alpha", 1.0, 10, 'R')];
        let app = app(processes);
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let buf = terminal.backend().buffer();
        for y in 1..11 {
            assert_eq!(buf[(79, y)].symbol(), "│", "y = {y}");
        }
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
