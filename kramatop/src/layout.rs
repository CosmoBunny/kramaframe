//! Panel composition: which panels are visible and where they tile.
//!
//! Layouts are binary trees of splits (see [`tree::Tiling`]), so panels always
//! fill the terminal exactly. Rects are interpolated over time by the animator,
//! so toggles and resizes animate instead of snapping.

pub mod tree;

pub use tree::Tiling;

use ratatui::layout::Rect;

/// Panels, indexed by their slot in the tiling arrays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Process = 0,
    Net = 1,
    Gpu = 2,
    Cpu = 3,
    Ram = 4,
    Disk = 5,
    Monitor = 6,
}

pub const PANEL_COUNT: usize = 7;

/// Entries listed in the menu: six panels, graph style, refresh and FPS.
pub const MENU_ENTRIES: usize = 9;

/// Menu entry that cycles the history graph glyph style.
pub const GRAPH_STYLE_MENU: usize = 6;

/// Menu entries that adjust the refresh interval and the frame rate.
pub const REFRESH_MENU: usize = 7;
pub const FPS_MENU: usize = 8;

/// Panels in menu and digit-key order: `1` CPU, `2` Process, `3` RAM,
/// `4` Networking, `5` Disk, `6` GPU.
pub const MENU_PANELS: [Panel; 6] = [
    Panel::Cpu,
    Panel::Process,
    Panel::Ram,
    Panel::Net,
    Panel::Disk,
    Panel::Gpu,
];

impl Panel {
    pub const ALL: [Panel; PANEL_COUNT] = [
        Panel::Process,
        Panel::Net,
        Panel::Gpu,
        Panel::Cpu,
        Panel::Ram,
        Panel::Disk,
        Panel::Monitor,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    /// Panel for a menu row, or `None` for the graph style row.
    pub fn from_menu(index: usize) -> Option<Panel> {
        MENU_PANELS.get(index).copied()
    }

    /// Whether `panel` can be drawn in `mode`. The process table, RAM gauge
    /// and monitor are detail only; the CPU panel is graph only.
    pub fn supports_mode(self, mode: Mode) -> bool {
        !matches!(
            (self, mode),
            (Panel::Process, Mode::Graph)
                | (Panel::Cpu, Mode::Detail)
                | (Panel::Ram, Mode::Graph)
                | (Panel::Monitor, Mode::Graph)
        )
    }

    /// The only mode a single-mode panel supports.
    pub fn only_mode(self) -> Option<Mode> {
        match self {
            Panel::Process | Panel::Ram | Panel::Monitor => Some(Mode::Detail),
            Panel::Cpu => Some(Mode::Graph),
            _ => None,
        }
    }

    /// Human-readable name used by the menu.
    pub fn label(self) -> &'static str {
        match self {
            Panel::Process => "Process",
            Panel::Net => "Networking",
            Panel::Gpu => "GPU",
            Panel::Cpu => "CPU",
            Panel::Ram => "RAM",
            Panel::Disk => "Disk",
            Panel::Monitor => "Process monitor",
        }
    }
}

/// Module panels in tiling order (the process table is split off).
pub const PANEL_ORDER: [Panel; 6] = [
    Panel::Cpu,
    Panel::Ram,
    Panel::Net,
    Panel::Disk,
    Panel::Gpu,
    Panel::Monitor,
];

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
        slots[Panel::Cpu.index()] = Some(Mode::Graph);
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
        let mode = if panel.supports_mode(mode) {
            mode
        } else {
            panel.only_mode().unwrap_or(mode)
        };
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

    /// Shows `panel` in `mode`, clamped to the modes the panel supports.
    pub fn set(&mut self, panel: Panel, mode: Mode) {
        let mode = if panel.supports_mode(mode) {
            mode
        } else {
            panel.only_mode().unwrap_or(mode)
        };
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
    fn menu_entries_follow_the_new_key_order() {
        assert_eq!(Panel::from_menu(0), Some(Panel::Cpu));
        assert_eq!(Panel::from_menu(1), Some(Panel::Process));
        assert_eq!(Panel::from_menu(2), Some(Panel::Ram));
        assert_eq!(Panel::from_menu(3), Some(Panel::Net));
        assert_eq!(Panel::from_menu(4), Some(Panel::Disk));
        assert_eq!(Panel::from_menu(5), Some(Panel::Gpu));
        assert_eq!(Panel::from_menu(6), None, "the style row has no panel");
        assert_eq!(PANEL_COUNT, 7);
    }

    #[test]
    fn toggling_switches_modes_and_hides() {
        let mut set = PanelSet::default();
        // CPU is graph-only and RAM is detail-only now.
        assert_eq!(set.mode(Panel::Cpu), Some(Mode::Graph));
        assert_eq!(set.mode(Panel::Ram), Some(Mode::Detail));
        set.toggle(Panel::Ram, Mode::Graph);
        assert_eq!(set.mode(Panel::Ram), None, "graph request clamps and hides");
        set.toggle(Panel::Ram, Mode::Graph);
        assert_eq!(set.mode(Panel::Ram), Some(Mode::Detail));

        // CPU clamps detail to graph and hides on the second press.
        set.toggle(Panel::Cpu, Mode::Detail);
        assert_eq!(set.mode(Panel::Cpu), None);
        set.toggle(Panel::Cpu, Mode::Detail);
        assert_eq!(set.mode(Panel::Cpu), Some(Mode::Graph));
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
        assert!(cpu.y < net.y, "CPU/RAM form the first row");
        assert_eq!(net.width + gpu.width, cpu.width + ram.width);
    }

    #[test]
    fn five_modules_all_get_a_slot() {
        let mut set = PanelSet::default();
        for panel in [Panel::Net, Panel::Gpu, Panel::Disk] {
            set.toggle(panel, Mode::Detail);
        }
        let area = area();
        let rects = Tiling::default_for(&set, false).rects(area);
        for panel in [Panel::Cpu, Panel::Ram, Panel::Net, Panel::Gpu, Panel::Disk] {
            let rect = rects[panel.index()];
            assert!(rect.width > 0 && rect.height > 0, "{panel:?} missing");
        }
        let covered: u32 = rects
            .iter()
            .map(|rect| u32::from(rect.width) * u32::from(rect.height))
            .sum();
        assert_eq!(
            covered,
            u32::from(area.width) * u32::from(area.height),
            "the five modules still fill the body"
        );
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
