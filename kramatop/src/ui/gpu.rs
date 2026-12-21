//! GPU panel.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

use crate::app::App;
use crate::bars;
use crate::layout::Panel;
use crate::metrics::GpuSnapshot;
use crate::theme::Theme;
use crate::ui::frame;
use crate::ui::memory::human_bytes;

/// Writes `text` at `(x, y)`, clipped to `right`, and returns the next column.
fn put(buf: &mut Buffer, x: u16, y: u16, right: u16, text: &str, style: Style) -> u16 {
    let max = right.saturating_sub(x);
    if max == 0 {
        return x;
    }
    let slice = match text.char_indices().nth(max as usize) {
        Some((i, _)) => &text[..i],
        None => text,
    };
    buf.set_string(x, y, slice, style);
    x + slice.chars().count() as u16
}

/// Paints a compact block bar: `█` for the filled part, `░` for the rest.
fn draw_bar(buf: &mut Buffer, x: u16, y: u16, width: u16, value: f32, color: Color, empty: Color) {
    if width == 0 {
        return;
    }
    let filled = bars::filled_cells(value, width);
    for i in 0..width {
        let cell = &mut buf[(x + i, y)];
        if i < filled {
            cell.set_symbol("█");
            cell.set_fg(color);
        } else {
            cell.set_symbol("░");
            cell.set_fg(empty);
        }
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, theme: &Theme) {
    draw(
        f.buffer_mut(),
        area,
        &app.snapshot().gpu,
        app.displayed().gpu,
        app.focused_panel() == Panel::Gpu,
        app.focus_progress(Panel::Gpu),
        app.action_label(Panel::Gpu),
        theme,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw(
    buf: &mut Buffer,
    area: Rect,
    gpu: &GpuSnapshot,
    displayed_usage: f32,
    focused: bool,
    focus: f32,
    action: Option<&str>,
    theme: &Theme,
) {
    // Never hand the frame an out-of-bounds area.
    let area = area.intersection(buf.area);
    if area.width == 0 || area.height == 0 {
        return;
    }

    let inner = frame::render(buf, area, "GPU", focused, focus, action, theme);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let right = inner.right();
    let dim = Style::default().fg(theme.muted);
    let secondary = Style::default().fg(theme.secondary);
    let accent = Style::default().fg(theme.accent);

    if !gpu.available {
        // Dim, horizontally centred on the middle row.
        let y = inner.y + inner.height / 2;
        let message = "GPU unavailable";
        let width = message.chars().count() as u16;
        let x = inner.x + inner.width.saturating_sub(width) / 2;
        put(buf, x, y, right, message, dim);
        return;
    }

    let mut y = inner.y;

    // Name.
    put(buf, inner.x, y, right, &gpu.name, accent);
    y += 1;

    // Usage bar with the percentage right-aligned.
    if y < inner.bottom() && gpu.usage.is_some() {
        let usage = displayed_usage;
        let pct = format!("{:>3}%", bars::percent(usage));
        let pct_x = right.saturating_sub(pct.chars().count() as u16);
        put(buf, pct_x, y, right, &pct, secondary);
        let bar_x = inner.x;
        let bar_right = pct_x.saturating_sub(1);
        if bar_right > bar_x {
            draw_bar(
                buf,
                bar_x,
                y,
                bar_right - bar_x,
                usage,
                theme.accent,
                theme.dim,
            );
        }
        y += 1;
    }

    // VRAM used / total.
    if y < inner.bottom()
        && let (Some(used), Some(total)) = (gpu.vram_used, gpu.vram_total)
    {
        let text = format!("VRAM {} / {}", human_bytes(used), human_bytes(total));
        put(buf, inner.x, y, right, &text, secondary);
        y += 1;
    }

    // Temperature and frequency share the last line, each omitted when absent.
    if y < inner.bottom() {
        let mut x = inner.x;
        if let Some(temp) = gpu.temp_c {
            x = put(buf, x, y, right, &format!("{temp}°C"), dim);
        }
        if let Some(freq) = gpu.freq_mhz {
            if x > inner.x {
                x = put(buf, x, y, right, "  ", dim);
            }
            let _ = put(buf, x, y, right, &format!("{freq} MHz"), dim);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::config::Config;
    use crate::metrics::{Metrics, SystemSnapshot};

    struct FixedGpu(GpuSnapshot);

    impl Metrics for FixedGpu {
        fn sample(&mut self) -> SystemSnapshot {
            SystemSnapshot {
                gpu: self.0.clone(),
                ..SystemSnapshot::default()
            }
        }
    }

    fn app(gpu: GpuSnapshot) -> App {
        App::new(Box::new(FixedGpu(gpu)), Config::default())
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

    fn populated() -> GpuSnapshot {
        GpuSnapshot {
            name: "NVIDIA RTX".to_string(),
            available: true,
            usage: Some(0.5),
            vram_used: Some(1024 * 1024 * 1024),
            vram_total: Some(4 * 1024 * 1024 * 1024),
            temp_c: Some(55),
            freq_mhz: Some(1500),
        }
    }

    #[test]
    fn empty_snapshot_renders_without_panic() {
        let text = render_to_string(&app(GpuSnapshot::default()), 40, 8);
        assert!(text.contains("GPU"));
    }

    #[test]
    fn populated_snapshot_shows_all_fields() {
        let text = render_to_string(&app(populated()), 50, 10);
        assert!(text.contains("NVIDIA RTX"));
        assert!(text.contains("50%"));
        assert!(text.contains("1.0 GiB"));
        assert!(text.contains("4.0 GiB"));
        assert!(text.contains("55°C"));
        assert!(text.contains("1500 MHz"));
        assert!(text.contains('█'));
    }

    #[test]
    fn unavailable_gpu_shows_message() {
        let text = render_to_string(&app(GpuSnapshot::default()), 40, 8);
        assert!(text.contains("GPU unavailable"));
    }

    #[test]
    fn missing_optional_fields_are_omitted() {
        let gpu = GpuSnapshot {
            name: "Mystery".to_string(),
            available: true,
            ..GpuSnapshot::default()
        };
        let text = render_to_string(&app(gpu), 40, 8);
        assert!(text.contains("Mystery"));
        assert!(!text.contains("°C"));
        assert!(!text.contains("MHz"));
        assert!(!text.contains("VRAM"));
        assert!(!text.contains('%'));
    }

    #[test]
    fn tiny_area_renders_without_panic() {
        let app = app(populated());
        for (w, h) in [(1, 1), (2, 2), (3, 4), (10, 2), (5, 10)] {
            let _ = render_to_string(&app, w, h);
        }
    }

    #[test]
    fn zero_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(GpuSnapshot::default()),
                    Rect::default(),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }

    #[test]
    fn offscreen_area_is_a_no_op() {
        let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
        terminal
            .draw(|frame| {
                render(
                    frame,
                    &app(populated()),
                    Rect::new(40, 20, 10, 5),
                    &crate::theme::THEMES[0],
                )
            })
            .unwrap();
    }
}
