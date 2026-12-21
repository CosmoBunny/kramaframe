//! Panel composition: which panels are visible and where they tile.
//!
//! Layouts are binary trees of splits (see [`tree::Tiling`]), so panels always
//! fill the terminal exactly. Rects are interpolated over time by the animator,
//! so toggles and resizes animate instead of snapping.

pub mod tree;

pub use tree::Tiling;

use ratatui::layout::Rect;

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

/// Entries listed in the menu (`0..=9`).
pub const MENU_ENTRIES: usize = 10;

/// Menu entry that cycles the history graph glyph style.
pub const GRAPH_STYLE_MENU: usize = 9;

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
#[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Panels that are on, with their modes.
    pub fn entries(&self) -> Vec<(Panel, Mode)> {
        Panel::ALL
            .iter()
            .copied()
            .filter_map(|panel| self.mode(panel).map(|mode| (panel, mode)))
            .collect()
    }

    /// A set with every panel hidden.
    pub fn empty() -> Self {
        Self {
            slots: [None; PANEL_COUNT],
        }
    }

    /// Shows `panel` in `mode`.
    pub fn set(&mut self, panel: Panel, mode: Mode) {
        self.slots[panel.index()] = Some(mode);
    }
}

/// Smallest panel the user can resize down to.
pub const MIN_WIDTH: u16 = 8;
pub const MIN_HEIGHT: u16 = 3;

/// Screen split: the body fills the whole terminal.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub body: Rect,
}

pub fn screen(area: Rect) -> Screen {
    Screen { body: area }
}

/// Which edges of a panel a mouse drag is moving.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    pub fn is_empty(self) -> bool {
        !(self.left || self.right || self.top || self.bottom)
    }
}

impl Dir {
    pub fn opposite(self) -> Self {
        match self {
            Dir::Left => Dir::Right,
            Dir::Right => Dir::Left,
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
        }
    }
}

/// Direction for keyboard focus, resize and move steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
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
        let rects = Tiling::default_for(&set, false).rects(area());
        let process = rects[Panel::Process.index()];
        let cpu = rects[Panel::Cpu.index()];
        let ram = rects[Panel::Ram.index()];
        assert!(process.height >= 6);
        assert!(process.height < cpu.height, "process table stays compact");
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
        let rects = Tiling::default_for(&set, false).rects(area());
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
        let rects = Tiling::default_for(&set, false).rects(area());
        assert_eq!(rects[Panel::Process.index()], area());
    }

    #[test]
    fn narrow_terminals_stack_modules() {
        // Default set: CPU + RAM modules visible.
        let set = PanelSet::default();
        let rects = Tiling::default_for(&set, true).rects(Rect::new(0, 0, 60, 40));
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
    fn screen_body_fills_the_terminal() {
        let screen = screen(area());
        assert_eq!(screen.body, area());
    }
}
