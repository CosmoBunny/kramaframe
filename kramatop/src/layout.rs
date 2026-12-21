//! Panel composition: which panels are visible and where they tile.
//!
//! Rects are interpolated over time by the animator, so a toggle shrinks the
//! closing panel while its neighbours grow into the freed space.

use ratatui::layout::{Constraint, Layout, Rect};

/// Panels, indexed by menu position: `0` process, `1..=4` modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Process = 0,
    Net = 1,
    Gpu = 2,
    Cpu = 3,
    Ram = 4,
}

pub const PANEL_COUNT: usize = 5;

/// Entries listed in the menu (`0..=8`).
pub const MENU_ENTRIES: usize = 9;

impl Panel {
    pub const ALL: [Panel; PANEL_COUNT] = [
        Panel::Process,
        Panel::Net,
        Panel::Gpu,
        Panel::Cpu,
        Panel::Ram,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    /// Menu entry for a panel: `0` is the process table, `1..=4` are modules
    /// in detail mode and `5..=8` the same modules as graphs.
    pub fn from_menu(index: usize) -> Option<(Panel, Mode)> {
        match index {
            0 => Some((Panel::Process, Mode::Detail)),
            1..=4 => Some((PANEL_ORDER[index - 1], Mode::Detail)),
            5..=8 => Some((PANEL_ORDER[index - 5], Mode::Graph)),
            _ => None,
        }
    }
}

/// Module panels in menu order.
const PANEL_ORDER: [Panel; 4] = [Panel::Net, Panel::Gpu, Panel::Cpu, Panel::Ram];

/// How a module is drawn: detailed values or a history graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Detail,
    Graph,
}

/// Which panels are on, and in which mode.
#[derive(Clone, Debug)]
pub struct PanelSet {
    slots: [Option<Mode>; PANEL_COUNT],
}

impl Default for PanelSet {
    fn default() -> Self {
        let mut slots = [None; PANEL_COUNT];
        // CPU + RAM detail and the process table make a useful first screen;
        // the GPU starts hidden since most machines have no readable counters.
        slots[Panel::Process.index()] = Some(Mode::Detail);
        slots[Panel::Cpu.index()] = Some(Mode::Detail);
        slots[Panel::Ram.index()] = Some(Mode::Detail);
        Self { slots }
    }
}

impl PanelSet {
    pub fn mode(&self, panel: Panel) -> Option<Mode> {
        self.slots[panel.index()]
    }

    pub fn is_shown(&self, panel: Panel) -> bool {
        self.slots[panel.index()].is_some()
    }

    /// Pressing a panel's key when it is hidden (or shown in the other mode)
    /// shows it in `mode`; pressing it again in the same mode hides it.
    pub fn toggle(&mut self, panel: Panel, mode: Mode) {
        let slot = &mut self.slots[panel.index()];
        *slot = if *slot == Some(mode) {
            None
        } else {
            Some(mode)
        };
    }

    pub fn visible_modules(&self) -> usize {
        self.slots[1..].iter().filter(|slot| slot.is_some()).count()
    }
}

/// Screen split: a fixed header and footer around the body.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub header: Rect,
    pub body: Rect,
    pub footer: Rect,
}

pub fn screen(area: Rect) -> Screen {
    let rows = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(area);
    Screen {
        header: rows[0],
        body: rows[1],
        footer: rows[2],
    }
}

/// Target rect of every panel. Panels that are hidden get a zero-size rect;
/// the app anchors that at the panel's last centre so it collapses in place.
pub fn tile(area: Rect, set: &PanelSet) -> [Rect; PANEL_COUNT] {
    let mut rects = [Rect::default(); PANEL_COUNT];
    let modules = set.visible_modules();
    let process = set.is_shown(Panel::Process);

    let (module_area, process_area) = match (modules > 0, process) {
        (true, true) => {
            // Panels get a btop-like cap; spare height belongs to processes.
            let rows = Layout::vertical([Constraint::Max(14), Constraint::Min(6)]).split(area);
            (rows[0], rows[1])
        }
        (true, false) => (area, Rect::default()),
        (false, true) => (Rect::default(), area),
        (false, false) => (Rect::default(), Rect::default()),
    };

    if process {
        rects[Panel::Process.index()] = process_area;
    }

    let cells = tile_modules(module_area, modules, area.width < 80);
    let mut next = 0;
    for panel in PANEL_ORDER {
        if set.is_shown(panel) {
            rects[panel.index()] = cells[next];
            next += 1;
        }
    }

    rects
}

/// Tiles `count` module panels inside `area`.
fn tile_modules(area: Rect, count: usize, narrow: bool) -> [Rect; 4] {
    let mut out = [Rect::default(); 4];
    if count == 0 {
        return out;
    }

    // One panel, or a narrow terminal: stack full-width rows.
    if count == 1 || narrow {
        let rows = Layout::vertical(vec![Constraint::Ratio(1, count as u32); count]).split(area);
        out[..count].copy_from_slice(&rows[..count]);
        return out;
    }

    match count {
        2 => {
            let cols = Layout::horizontal([Constraint::Ratio(1, 2); 2]).split(area);
            out[..2].copy_from_slice(&cols[..2]);
        }
        3 => {
            // Two on top, one full-width underneath.
            let rows = Layout::vertical([Constraint::Ratio(1, 2); 2]).split(area);
            let top = Layout::horizontal([Constraint::Ratio(1, 2); 2]).split(rows[0]);
            out[0] = top[0];
            out[1] = top[1];
            out[2] = rows[1];
        }
        _ => {
            let rows = Layout::vertical([Constraint::Ratio(1, 2); 2]).split(area);
            let top = Layout::horizontal([Constraint::Ratio(1, 2); 2]).split(rows[0]);
            let bottom = Layout::horizontal([Constraint::Ratio(1, 2); 2]).split(rows[1]);
            out = [top[0], top[1], bottom[0], bottom[1]];
        }
    }
    out
}

/// Interpolates two rects; integer rounding keeps every edge on the grid.
pub fn lerp_rect(from: Rect, to: Rect, t: f32) -> Rect {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u16, b: u16| (a as f32 + (b as f32 - a as f32) * t).round() as u16;
    Rect::new(
        mix(from.x, to.x),
        mix(from.y, to.y),
        mix(from.width, to.width),
        mix(from.height, to.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::new(0, 0, 120, 40)
    }

    #[test]
    fn menu_entries_map_to_panels_and_modes() {
        assert_eq!(Panel::from_menu(0), Some((Panel::Process, Mode::Detail)));
        assert_eq!(Panel::from_menu(1), Some((Panel::Net, Mode::Detail)));
        assert_eq!(Panel::from_menu(4), Some((Panel::Ram, Mode::Detail)));
        assert_eq!(Panel::from_menu(5), Some((Panel::Net, Mode::Graph)));
        assert_eq!(Panel::from_menu(8), Some((Panel::Ram, Mode::Graph)));
        assert_eq!(Panel::from_menu(9), None);
    }

    #[test]
    fn toggling_switches_modes_and_hides() {
        let mut set = PanelSet::default();
        assert_eq!(set.mode(Panel::Cpu), Some(Mode::Detail));
        set.toggle(Panel::Cpu, Mode::Graph);
        assert_eq!(set.mode(Panel::Cpu), Some(Mode::Graph));
        set.toggle(Panel::Cpu, Mode::Graph);
        assert_eq!(set.mode(Panel::Cpu), None);
        set.toggle(Panel::Cpu, Mode::Detail);
        assert_eq!(set.mode(Panel::Cpu), Some(Mode::Detail));
    }

    #[test]
    fn default_tiling_fills_the_body_without_overlap() {
        let set = PanelSet::default();
        let rects = tile(area(), &set);
        let process = rects[Panel::Process.index()];
        let cpu = rects[Panel::Cpu.index()];
        let ram = rects[Panel::Ram.index()];
        assert!(process.height >= 6);
        assert_eq!(cpu.y, ram.y);
        assert_eq!(cpu.height, ram.height);
        assert_eq!(cpu.y + cpu.height, process.y);
        assert_eq!(rects[Panel::Net.index()], Rect::default());
    }

    #[test]
    fn four_modules_tile_as_a_grid() {
        let mut set = PanelSet::default();
        for (panel, mode) in [(Panel::Net, Mode::Graph), (Panel::Gpu, Mode::Detail)] {
            set.toggle(panel, mode);
        }
        let rects = tile(area(), &set);
        let net = rects[Panel::Net.index()];
        let gpu = rects[Panel::Gpu.index()];
        let cpu = rects[Panel::Cpu.index()];
        let ram = rects[Panel::Ram.index()];
        assert_eq!(net.y, gpu.y);
        assert_eq!(cpu.y, ram.y);
        assert!(cpu.y > net.y);
        assert_eq!(net.width + gpu.width, cpu.width + ram.width);
    }

    #[test]
    fn only_process_uses_the_whole_body() {
        let mut set = PanelSet::default();
        set.toggle(Panel::Cpu, Mode::Detail);
        set.toggle(Panel::Ram, Mode::Detail);
        let rects = tile(area(), &set);
        assert_eq!(rects[Panel::Process.index()], area());
    }

    #[test]
    fn narrow_terminals_stack_modules() {
        // Default set: CPU + RAM modules visible.
        let set = PanelSet::default();
        let rects = tile(Rect::new(0, 0, 60, 40), &set);
        let cpu = rects[Panel::Cpu.index()];
        let ram = rects[Panel::Ram.index()];
        assert_eq!(cpu.x, ram.x);
        assert_eq!(cpu.width, ram.width);
        assert!(ram.y >= cpu.y + cpu.height);
    }

    #[test]
    fn lerp_rect_hits_both_ends_and_midpoint() {
        let a = Rect::new(0, 0, 10, 4);
        let b = Rect::new(20, 10, 30, 8);
        assert_eq!(lerp_rect(a, b, 0.0), a);
        assert_eq!(lerp_rect(a, b, 1.0), b);
        assert_eq!(lerp_rect(a, b, 0.5), Rect::new(10, 5, 20, 6));
    }

    #[test]
    fn screen_splits_header_body_footer() {
        let screen = screen(area());
        assert_eq!(screen.header.height, 3);
        assert_eq!(screen.footer.height, 1);
        assert_eq!(screen.body.y, 3);
        assert_eq!(screen.body.height, 36);
    }
}
