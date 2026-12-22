//! Mounted filesystems: a floppy gauge for the selected mount and its details.
//!
//! `↑`/`↓` walk the real mounts collected by the metrics backend. The floppy is
//! a fixed icon whose inner label bar grows with used space; `*` marks the free
//! margin around the disk body.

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

/// Draws the floppy icon from the supplied art: a solid body, a capacity tag
/// and a ring chart in the inner window. The `*` margin of the art means
/// available space, so it is painted as a gray surface instead of a glyph.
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
    let body = Style::default().fg(theme.secondary);
    let free = Style::default().bg(theme.surface);
    let label_style = Style::default().fg(theme.background).bg(theme.secondary);

    let inner_w = width as usize;
    for y in 0..height {
        for x in 0..width {
            let (symbol, style) = match (x, y) {
                (_, 0) => ("█", body),
                (_, 7) if y == height - 1 => {
                    if x < 10 {
                        ("█", body)
                    } else {
                        (" ", free)
                    }
                }
                (0 | 1, _) => ("█", body),
                (16 | 17, 1..=6) => (" ", free),
                _ => (" ", Style::default()),
            };
            let cell = &mut buf[(area.x + x, area.y + y)];
            cell.set_symbol(symbol);
            cell.set_style(style);
        }
    }

    // Capacity tag on the third row, matching `█512GB██` in the art.
    if height >= 3 && inner_w >= 9 {
        let capacity = short_size(storage.total);
        let text = capacity.as_str();
        let tag_w = text.chars().count() + 3;
        let start = 4usize.min(inner_w.saturating_sub(tag_w + 1));
        buf.set_string(
            area.x + start as u16,
            area.y + 2,
            format!("█{text}██"),
            label_style,
        );
    }

    // Ring chart in the inner window (rows 3..=5, columns 4..=11).
    if height >= 6 && inner_w >= 13 {
        let ring = Rect::new(area.x + 4, area.y + 3, 8, 3);
        draw_ring(buf, ring, used, theme);
    }
}

/// Braille dot bits for the 2x4 dot grid inside one cell.
const BRAILLE_BITS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// Draws a ring chart in `area` using braille dots. The filled arc starts at
/// the top and runs clockwise for `value` (`0..=1`).
fn draw_ring(buf: &mut Buffer, area: Rect, value: f32, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let value = value.clamp(0.0, 1.0);
    let dots_w = area.width as f32 * 2.0;
    let dots_h = area.height as f32 * 4.0;
    let cx = dots_w / 2.0;
    let cy = dots_h / 2.0;
    let outer = (dots_w.min(dots_h) / 2.0 - 0.5).max(1.0);
    let inner = (outer * 0.55).max(0.5);
    let filled_angle = value * std::f32::consts::TAU;
    let filled_style = Style::default().fg(theme.accent);
    let empty_style = Style::default().fg(theme.dim);

    for cy_cell in 0..area.height {
        for cx_cell in 0..area.width {
            let mut bits = 0u8;
            let mut any_filled = false;
            for (dx_cell, col) in (0..2).enumerate() {
                for (dy_cell, row) in (0..4).enumerate() {
                    let dx = cx_cell as f32 * 2.0 + dx_cell as f32 + 0.5 - cx;
                    let dy = cy_cell as f32 * 4.0 + dy_cell as f32 + 0.5 - cy;
                    let dist = (dx * dx + dy * dy).sqrt();
                    if dist < inner || dist > outer {
                        continue;
                    }
                    bits |= BRAILLE_BITS[col][row];
                    let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
                    if angle <= filled_angle {
                        any_filled = true;
                    }
                }
            }
            if bits == 0 {
                continue;
            }
            let cell = &mut buf[(area.x + cx_cell, area.y + cy_cell)];
            cell.set_symbol(
                &char::from_u32(0x2800 + u32::from(bits))
                    .unwrap_or(' ')
                    .to_string(),
            );
            cell.set_style(if any_filled {
                filled_style
            } else {
                empty_style
            });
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

    // No separate usage bar: the floppy's ring chart is the usage gauge.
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
        assert!(
            text.chars()
                .any(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch)),
            "ring chart missing:\n{text}"
        );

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
}
