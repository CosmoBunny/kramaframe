//! Storage devices: a floppy gauge for the selected device and its details.
//!
//! `↑`/`↓` walk the devices collected by the metrics backend. The floppy is a
//! fixed icon whose inner usage bar grows with used space; the margin around
//! the disk body is painted as a gray surface for available space.

use core::fmt::Write as _;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::App;
use crate::fmt::SmallStr;
use crate::layout::Panel;
use crate::metrics::DiskStorage;
use crate::theme::Theme;
use crate::ui::frame;
use crate::ui::memory::human_bytes_compact;

/// Width and height of the fixed floppy icon.
const FLOPPY_WIDTH: u16 = 18;
const FLOPPY_HEIGHT: u16 = 8;
/// Cells between the floppy and the details.
const GAP: u16 = 1;
/// Narrowest details block worth placing beside the floppy.
const MIN_DETAILS: u16 = 18;

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    let inner = frame::render(
        f.buffer_mut(),
        area,
        "DISKS",
        app.focused_panel() == Panel::Disk,
        app.focus_progress(Panel::Disk),
        app.action_labels(Panel::Disk),
        theme,
    );
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let disk = &app.snapshot().disk;
    if disk.storages.is_empty() {
        draw_message(
            f.buffer_mut(),
            inner,
            "no mounted disks",
            Style::default().fg(theme.muted),
        );
        return;
    }
    let selected = app.disk_selected().min(disk.storages.len() - 1);
    let Some(storage) = app.selected_storage() else {
        return;
    };

    let beside = inner.width >= FLOPPY_WIDTH + GAP + MIN_DETAILS;
    if beside {
        draw_floppy(
            f.buffer_mut(),
            Rect::new(inner.x, inner.y, FLOPPY_WIDTH, inner.height),
            storage,
            theme,
        );
    }
    let details = if beside {
        Rect {
            x: inner.x + FLOPPY_WIDTH + GAP,
            width: inner.width - FLOPPY_WIDTH - GAP,
            ..inner
        }
    } else {
        inner
    };
    draw_details(
        f.buffer_mut(),
        details,
        storage,
        selected,
        disk.storages.len(),
        &disk.health,
        theme,
    );
}

/// Short capacity label that fits the floppy's 8-cell label window.
fn short_size(bytes: u64) -> SmallStr<8> {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let mut out = SmallStr::<8>::new();
    if value >= 100.0 || unit == 0 {
        let _ = write!(out, "{value:.0}{}", UNITS[unit]);
    } else if value >= 10.0 {
        let _ = write!(out, "{value:.1}{}", UNITS[unit]);
    } else {
        let _ = write!(out, "{value:.2}{}", UNITS[unit]);
    }
    out
}

/// Capacity text for the floppy tag: exactly five cells, with a `B` suffix so
/// `512G` reads `512GB` like the art.
fn capacity_text(bytes: u64) -> SmallStr<8> {
    let short = short_size(bytes);
    let text = short.as_str();
    let mut out = SmallStr::<8>::new();
    let _ = write!(out, "{text}");
    if !text.ends_with('B') && text.chars().count() < 5 {
        let _ = write!(out, "B");
    }
    while out.as_str().chars().count() < 5 {
        let _ = write!(out, " ");
    }
    out
}

/// Draws the floppy icon from the supplied art: a solid body, a capacity tag
/// and a three-row usage bar in the inner window. The margin of the art means
/// available space, so it is painted as a gray surface instead of a glyph; the
/// rest of the interior stays transparent.
fn draw_floppy(buf: &mut Buffer, area: Rect, storage: &DiskStorage, theme: &Theme) {
    let width = area.width.min(FLOPPY_WIDTH);
    let height = area.height.min(FLOPPY_HEIGHT);
    if width < 6 || height < 3 {
        return;
    }
    let used = if storage.total == 0 {
        0.0
    } else {
        (storage.used as f32 / storage.total as f32).clamp(0.0, 1.0)
    };
    let body = Style::default().fg(theme.text);
    let free = Style::default().bg(theme.surface);
    // Only the value is inverted: dark text on a primary-colored fill.
    let value_style = Style::default().fg(theme.background).bg(theme.text);
    let bar_style = Style::default().fg(theme.text);

    let inner_w = width as usize;
    for y in 0..height {
        for x in 0..width {
            let (symbol, style) = if y == 0 {
                ("█", body)
            } else if y == height - 1 {
                if x < 10 { ("█", body) } else { (" ", free) }
            } else if x < 2 {
                ("█", body)
            } else if x >= 16 {
                (" ", free)
            } else {
                (" ", Style::default())
            };
            let cell = &mut buf[(area.x + x, area.y + y)];
            cell.set_symbol(symbol);
            cell.set_style(style);
        }
    }

    // Capacity tag on the third row, matching `█512GB██` in the art: a light
    // body-colored box around five highlighted text cells.
    if height >= 3 && inner_w >= 13 {
        let capacity = capacity_text(storage.total);
        let y = area.y + 2;
        let x = area.x + 5;
        buf[(x, y)].set_symbol("█");
        buf[(x, y)].set_style(body);
        for (offset, ch) in capacity.as_str().chars().enumerate() {
            let cell = &mut buf[(x + 1 + offset as u16, y)];
            cell.set_symbol(&ch.to_string());
            cell.set_style(value_style);
        }
        for dx in 6..8 {
            let cell = &mut buf[(x + dx, y)];
            cell.set_symbol("█");
            cell.set_style(body);
        }
    }

    // Three rows of eight cells: the filled share of 24 slots, row-major.
    if height >= 6 && inner_w >= 13 {
        let slots = 8 * 3;
        let filled = (used * slots as f32).round() as usize;
        for row in 0..3 {
            for cell in 0..8 {
                let slot = row * 8 + cell;
                let (glyph, style) = if slot < filled {
                    ("▀", bar_style)
                } else {
                    (" ", Style::default())
                };
                let x = area.x + 5 + cell as u16;
                let y = area.y + 3 + row as u16;
                let target = &mut buf[(x, y)];
                target.set_symbol(glyph);
                target.set_style(style);
            }
        }
    }
}

/// Details beside the floppy: mount, device, used/free and a percentage bar.
fn draw_details(
    buf: &mut Buffer,
    area: Rect,
    storage: &DiskStorage,
    selected: usize,
    count: usize,
    health: &[crate::metrics::DiskHealth],
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let used = if storage.total == 0 {
        0.0
    } else {
        storage.used as f32 / storage.total as f32
    };
    let percent = (used * 100.0).round() as u32;
    let rows: [(Style, SmallStr<64>); 4] = [
        (Style::default().fg(theme.accent), {
            let mut text = SmallStr::new();
            let _ = write!(text, "{}", storage.name);
            text
        }),
        (Style::default().fg(theme.muted), {
            let mut text = SmallStr::new();
            let plural = if storage.mounts == 1 { "" } else { "s" };
            let _ = write!(text, "{} mounted filesystem{plural}", storage.mounts);
            text
        }),
        (Style::default().fg(theme.text), {
            let mut text = SmallStr::new();
            let _ = write!(
                text,
                "{} / {}",
                human_bytes_compact(storage.used),
                human_bytes_compact(storage.total)
            );
            text
        }),
        (Style::default().fg(theme.secondary), {
            let mut text = SmallStr::new();
            let _ = write!(
                text,
                "{} free · {percent}% used",
                human_bytes_compact(storage.avail)
            );
            text
        }),
    ];
    let hint = {
        let mut text = SmallStr::<64>::new();
        let _ = write!(text, "disk {}/{} · ↑↓ change", selected + 1, count);
        text
    };
    let mut y = area.y;
    for (style, text) in &rows {
        if y >= area.bottom() {
            return;
        }
        buf.set_stringn(area.x, y, text.as_str(), area.width as usize, *style);
        y += 1;
    }

    // No separate usage bar: the floppy's three-row bar is the usage gauge.
    if y < area.bottom() {
        buf.set_stringn(
            area.x,
            y,
            hint.as_str(),
            area.width as usize,
            Style::default().fg(theme.muted),
        );
        y += 1;
    }
    if y < area.bottom()
        && let Some(health) = health.iter().find(|h| h.device == storage.name)
    {
        let mut text = SmallStr::<64>::new();
        let state = match health.passed {
            Some(true) => "ok",
            Some(false) => "FAIL",
            None => "n/a",
        };
        let _ = write!(
            text,
            "{} health {state}",
            health.device.trim_start_matches("/dev/")
        );
        if let Some(used) = health.used_percent {
            let _ = write!(text, " · {used}% worn");
        }
        if let Some(errors) = health.media_errors {
            let _ = write!(text, " · {errors} err");
        }
        buf.set_stringn(
            area.x,
            y,
            text.as_str(),
            area.width as usize,
            Style::default().fg(theme.muted),
        );
    }
}

fn draw_message(buf: &mut Buffer, area: Rect, text: &str, style: Style) {
    let y = area.y + area.height / 2;
    buf.set_stringn(area.x, y, text, area.width as usize, style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::metrics::{DiskSnapshot, DiskStorage, Metrics, SystemSnapshot};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    struct Fixed(SystemSnapshot);

    impl Metrics for Fixed {
        fn sample(&mut self) -> SystemSnapshot {
            self.0.clone()
        }
    }

    fn storage(name: &str, total: u64, used: u64) -> DiskStorage {
        DiskStorage {
            name: name.into(),
            total,
            used,
            avail: total.saturating_sub(used),
            mounts: 1,
        }
    }

    fn app(storages: Vec<DiskStorage>) -> App {
        App::new(
            Box::new(Fixed(SystemSnapshot {
                disk: DiskSnapshot {
                    storages,
                    ..DiskSnapshot::default()
                },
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

    /// The floppy sits in the top-left of the panel interior, just inside the
    /// border: one cell in from each edge.
    const FLOPPY_X: u16 = 1;
    const FLOPPY_Y: u16 = 1;

    fn render_buffer(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render(frame, app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn large_app() -> App {
        let gib = 1024 * 1024 * 1024;
        app(vec![storage("sda", 512 * gib, 400 * gib)])
    }

    #[test]
    fn short_size_fits_the_label_window() {
        assert_eq!(short_size(0).as_str(), "0B");
        assert_eq!(short_size(512).as_str(), "512B");
        assert_eq!(short_size(1024).as_str(), "1.00K");
        assert_eq!(short_size(460 * 1024 * 1024 * 1024).as_str(), "460G");
        assert!(short_size(u64::MAX).as_str().chars().count() <= 7);
    }

    #[test]
    fn selected_storage_is_drawn_with_the_floppy_and_details() {
        let app = app(vec![storage("sda", 1000, 800), storage("sdb", 500, 100)]);
        let text = render_to_string(&app, 60, 14);
        assert!(text.contains("DISKS"));
        assert!(text.contains("sda"), "storage name missing:\n{text}");
        assert!(
            text.contains("mounted filesystem"),
            "mount count missing:\n{text}"
        );
        assert!(text.contains("80% used"), "details missing:\n{text}");
        assert!(text.contains("disk 1/2"), "selection hint missing:\n{text}");
        assert!(!text.contains('*'), "free margin is not a star:\n{text}");
        assert!(text.contains('▀'), "usage bar missing:\n{text}");

        // The margin is a gray surface, not a glyph.
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).unwrap();
        terminal
            .draw(|frame| render(frame, &app, frame.area(), &crate::theme::THEMES[0]))
            .unwrap();
        let buf = terminal.backend().buffer();
        // Panel border at x 0; the floppy margin sits at x 17.
        assert_eq!(buf[(17, 2)].symbol(), " ");
        assert_eq!(buf[(17, 2)].bg, crate::theme::THEMES[0].surface);
    }

    #[test]
    fn arrow_keys_change_the_selected_storage() {
        let mut app = app(vec![storage("sda", 1000, 800), storage("sdb", 500, 100)]);
        app.resize(Rect::new(0, 0, 60, 14));
        // Leave only the disk panel on screen so it owns the arrow keys.
        app.handle_key(ratatui::crossterm::event::KeyCode::Char('5'));
        for key in ['1', '2', '3'] {
            app.handle_key(ratatui::crossterm::event::KeyCode::Char(key));
        }
        assert_eq!(app.focused_panel(), Panel::Disk);
        assert_eq!(app.disk_selected(), 0);
        app.handle_key(ratatui::crossterm::event::KeyCode::Down);
        assert_eq!(app.disk_selected(), 1);
        let text = render_to_string(&app, 60, 14);
        assert!(text.contains("sdb"), "second storage not shown:\n{text}");
        assert!(
            text.contains("20% used"),
            "second storage not shown:\n{text}"
        );
        assert!(text.contains("disk 2/2"));
        app.handle_key(ratatui::crossterm::event::KeyCode::Up);
        assert_eq!(app.disk_selected(), 0);
    }

    #[test]
    fn empty_disk_list_renders_a_message() {
        let text = render_to_string(&app(Vec::new()), 40, 8);
        assert!(text.contains("no mounted disks"));
    }

    #[test]
    fn narrow_panels_drop_the_floppy_but_keep_details() {
        let app = app(vec![storage("sda", 1000, 500)]);
        let text = render_to_string(&app, 30, 10);
        assert!(!text.contains('*'));
        assert!(text.contains("50% used"), "details missing:\n{text}");
    }

    #[test]
    fn floppy_never_draws_literal_stars() {
        let text = render_to_string(&large_app(), 60, 14);
        assert!(
            !text.contains('*'),
            "available space must be a gray surface, not '*':\n{text}"
        );
    }

    #[test]
    fn floppy_right_margin_is_a_gray_surface() {
        let buf = render_buffer(&large_app(), 60, 14);
        let cell = &buf[(FLOPPY_X + 17, FLOPPY_Y + 2)];
        assert_eq!(cell.symbol(), " ");
        assert_eq!(cell.bg, crate::theme::THEMES[0].surface);
    }

    #[test]
    fn floppy_body_uses_the_primary_text_color() {
        let buf = render_buffer(&large_app(), 60, 14);
        assert_eq!(buf[(FLOPPY_X, FLOPPY_Y)].fg, crate::theme::THEMES[0].text);
        assert_eq!(
            buf[(FLOPPY_X + 1, FLOPPY_Y + 3)].fg,
            crate::theme::THEMES[0].text
        );
    }

    #[test]
    fn floppy_usage_bar_spans_three_rows() {
        let buf = render_buffer(&large_app(), 60, 14);
        // 400/512 GiB fills most of the 24 slots, so every row gets some fill.
        for row in 0..3 {
            let y = FLOPPY_Y + 3 + row;
            let filled = (0..8)
                .filter(|cell| buf[(FLOPPY_X + 5 + cell, y)].symbol() == "▀")
                .count();
            assert!(filled > 0, "row {row} has no filled cells");
            assert_eq!(buf[(FLOPPY_X + 5, y)].fg, crate::theme::THEMES[0].text);
        }
        let total = (0..3)
            .flat_map(|row| (0..8).map(move |cell| (row, cell)))
            .filter(|&(row, cell)| buf[(FLOPPY_X + 5 + cell, FLOPPY_Y + 3 + row)].symbol() == "▀")
            .count();
        let expected = (400.0_f32 / 512.0 * 24.0).round() as usize;
        assert_eq!(total, expected);
        // Empty slots stay transparent rather than picking up the margin gray.
        let empty = &buf[(FLOPPY_X + 5 + 7, FLOPPY_Y + 5)];
        assert_eq!(empty.symbol(), " ");
        assert_ne!(empty.bg, crate::theme::THEMES[0].surface);
    }

    #[test]
    fn floppy_body_matches_the_art_outline() {
        let buf = render_buffer(&large_app(), 60, 14);
        // Top row is solid across the full 18 cells.
        for x in 0..18 {
            assert_eq!(buf[(FLOPPY_X + x, FLOPPY_Y)].symbol(), "█", "x = {x}");
        }
        // Left edge is two cells wide on every row below it.
        for y in 1..8 {
            for x in 0..2 {
                assert_eq!(buf[(FLOPPY_X + x, FLOPPY_Y + y)].symbol(), "█");
            }
        }
        // Bottom row is solid for ten cells, then the gray margin.
        for x in 0..10 {
            assert_eq!(buf[(FLOPPY_X + x, FLOPPY_Y + 7)].symbol(), "█", "x = {x}");
        }
    }

    #[test]
    fn floppy_available_margin_is_gray_only_where_the_art_has_stars() {
        let buf = render_buffer(&large_app(), 60, 14);
        let surface = crate::theme::THEMES[0].surface;
        for y in 1..=6 {
            for x in 16..18 {
                let cell = &buf[(FLOPPY_X + x, FLOPPY_Y + y)];
                assert_eq!(cell.symbol(), " ", "x = {x}, y = {y}");
                assert_eq!(cell.bg, surface, "x = {x}, y = {y}");
            }
        }
        for x in 10..18 {
            let cell = &buf[(FLOPPY_X + x, FLOPPY_Y + 7)];
            assert_eq!(cell.symbol(), " ");
            assert_eq!(cell.bg, surface, "x = {x}");
        }
        // The interior is not painted with the margin gray.
        assert_ne!(buf[(FLOPPY_X + 8, FLOPPY_Y + 1)].bg, surface);
    }

    #[test]
    fn floppy_usage_bar_handles_empty_and_full() {
        let gib = 1024 * 1024 * 1024;
        let empty = render_buffer(&app(vec![storage("sda", 512 * gib, 0)]), 60, 14);
        let full = render_buffer(&app(vec![storage("sda", 512 * gib, 512 * gib)]), 60, 14);
        for row in 0..3 {
            let y = FLOPPY_Y + 3 + row;
            for cell in 0..8 {
                assert_eq!(empty[(FLOPPY_X + 5 + cell, y)].symbol(), " ");
                assert_eq!(full[(FLOPPY_X + 5 + cell, y)].symbol(), "▀");
            }
        }
    }

    #[test]
    fn floppy_capacity_tag_shows_a_large_total() {
        let buf = render_buffer(&large_app(), 60, 14);
        let tag: String = (5..13)
            .map(|dx| buf[(FLOPPY_X + dx, FLOPPY_Y + 2)].symbol())
            .collect();
        assert_eq!(tag, "█512GB██", "capacity tag: {tag:?}");
        let theme = &crate::theme::THEMES[0];
        assert_eq!(buf[(FLOPPY_X + 5, FLOPPY_Y + 2)].fg, theme.text);
        assert_eq!(buf[(FLOPPY_X + 6, FLOPPY_Y + 2)].bg, theme.text);
        assert_eq!(buf[(FLOPPY_X + 6, FLOPPY_Y + 2)].fg, theme.background);
    }
}
