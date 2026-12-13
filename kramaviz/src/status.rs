//! Optional status overlay: the floating " Status " panel with the current
//! device, spring tuning and theme.
//!
//! The panel is drawn straight into the frame buffer: labels and hints are
//! static strings and numbers are formatted into a fixed-size stack buffer, so
//! rendering a frame performs no heap allocation.

use std::fmt::Write as _;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, Borders};
use ratatui::Frame;

use crate::app::App;

/// Preferred panel size; capped by the space actually available.
const PANEL_WIDTH: u16 = 40;
const PANEL_HEIGHT: u16 = 6;

/// Label color shared by every field line.
const LABEL_COLOR: Color = Color::Gray;
/// Border color of the panel.
const BORDER_COLOR: Color = Color::DarkGray;

/// Draws the status panel (device, gravity, damping, theme).
pub fn render(f: &mut Frame, app: &App, area: Rect) {
    if !app.show_status() {
        return;
    }

    let Some(panel) = PanelArea::resolve(area) else {
        return;
    };

    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(BORDER_COLOR))
            .title(" Status "),
        panel,
    );
    draw_status(f.buffer_mut(), app, panel);
}

/// Placement of the floating panel: one cell in from the top-left corner,
/// never larger than the terminal.
struct PanelArea;

impl PanelArea {
    /// Returns the panel rectangle, or `None` when there is no room to draw.
    fn resolve(area: Rect) -> Option<Rect> {
        let width = PANEL_WIDTH.min(area.width.saturating_sub(2));
        let height = PANEL_HEIGHT.min(area.height.saturating_sub(2));
        if width == 0 || height == 0 {
            return None;
        }

        Some(Rect {
            x: area.x + 1,
            y: area.y + 1,
            width,
            height,
        })
    }
}

/// Writes every field line inside the bordered `panel` directly into `buf`.
fn draw_status(buf: &mut Buffer, app: &App, panel: Rect) {
    let inner = Rect {
        x: panel.x + 1,
        y: panel.y + 1,
        width: panel.width.saturating_sub(2),
        height: panel.height.saturating_sub(2),
    };

    let spring = app.spring();

    field(buf, inner, 0, "Device: ", app.device_name(), Color::Cyan);
    field(
        buf,
        inner,
        1,
        "Gravity: ",
        number(spring.stiffness).as_str(),
        Color::Yellow,
    );
    field(
        buf,
        inner,
        2,
        "Damping: ",
        number(spring.damping).as_str(),
        Color::Green,
    );
    field(buf, inner, 3, "Theme: ", app.theme().name, Color::Magenta);
}

/// Draws one `Label: value` row, clipping it to the panel width.
fn field(buf: &mut Buffer, inner: Rect, row: u16, label: &str, value: &str, color: Color) {
    let y = inner.y + row;
    if inner.height == 0 || y >= inner.y + inner.height {
        return;
    }

    let label_style = Style::default().fg(LABEL_COLOR);
    let value_style = Style::default().fg(color);
    let width = inner.width as usize;

    let (x, _) = buf.set_stringn(inner.x, y, label, width, label_style);
    let used = x.saturating_sub(inner.x) as usize;
    buf.set_stringn(x, y, value, width.saturating_sub(used), value_style);
}

/// Fixed-size formatting buffer: enough bytes for any number shown here, so
/// formatting never touches the heap.
struct NumBuf {
    bytes: [u8; 16],
    len: usize,
}

impl NumBuf {
    fn new() -> Self {
        Self {
            bytes: [0; 16],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        // Only whole UTF-8 strings are ever appended, so this cannot fail.
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for NumBuf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for byte in s.bytes() {
            if self.len == self.bytes.len() {
                return Err(std::fmt::Error);
            }
            self.bytes[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

/// Renders a spring parameter without noisy decimals.
fn number(value: f32) -> NumBuf {
    let mut buf = NumBuf::new();
    // Writing into a 16-byte buffer cannot realistically overflow for the
    // clamped spring range; ignore the result to keep the signature simple.
    let _ = write!(buf, "{value:.0}");
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_string(buf: &Buffer, x: u16, y: u16, width: u16) -> String {
        (x..x + width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn panel_is_inset_and_capped() {
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(
            PanelArea::resolve(area),
            Some(Rect::new(1, 1, PANEL_WIDTH, PANEL_HEIGHT))
        );
    }

    #[test]
    fn panel_shrinks_with_the_terminal() {
        let area = Rect::new(0, 0, 20, 6);
        assert_eq!(PanelArea::resolve(area), Some(Rect::new(1, 1, 18, 4)));
    }

    #[test]
    fn panel_disappears_when_too_small() {
        assert_eq!(PanelArea::resolve(Rect::new(0, 0, 2, 10)), None);
        assert_eq!(PanelArea::resolve(Rect::new(0, 0, 10, 2)), None);
        assert_eq!(PanelArea::resolve(Rect::new(0, 0, 0, 0)), None);
    }

    #[test]
    fn numbers_are_rounded() {
        assert_eq!(number(12.4).as_str(), "12");
        assert_eq!(number(12.6).as_str(), "13");
        assert_eq!(number(180.0).as_str(), "180");
    }

    #[test]
    fn status_is_drawn_into_the_buffer() {
        let app = App::new("Test Device".to_string());
        let panel = Rect::new(1, 1, PANEL_WIDTH, PANEL_HEIGHT);
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));

        draw_status(&mut buf, &app, panel);

        let inner_width = PANEL_WIDTH - 2;
        let inner_x = panel.x + 1;
        assert_eq!(
            line_string(&buf, inner_x, panel.y + 1, inner_width).trim_end(),
            "Device: Test Device"
        );
        assert_eq!(
            line_string(&buf, inner_x, panel.y + 4, inner_width).trim_end(),
            "Theme: Cyan"
        );
    }

    #[test]
    fn drawer_stays_inside_a_small_panel() {
        let app = App::new("A very long device name".to_string());
        let panel = Rect::new(1, 1, 12, 4);
        let area = Rect::new(0, 0, 14, 6);
        let mut buf = Buffer::empty(area);

        draw_status(&mut buf, &app, panel);

        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                assert!(!buf[(x, y)].symbol().is_empty());
            }
        }
        // Only the first inner row fits; its text is clipped to the panel.
        let row = line_string(&buf, panel.x + 1, panel.y + 1, panel.width - 2);
        assert_eq!(&row[..8], "Device: ");
        // The row below the panel stays blank.
        assert_eq!(
            line_string(&buf, panel.x + 1, panel.y + 3, panel.width - 2).trim(),
            ""
        );
    }
}
