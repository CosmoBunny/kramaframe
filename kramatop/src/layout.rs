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

/// Direction for keyboard focus, resize and move steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Whether `a` and `b` share at least one cell (touching edges are fine).
fn overlaps(a: Rect, b: Rect) -> bool {
    if a.width == 0 || a.height == 0 || b.width == 0 || b.height == 0 {
        return false;
    }
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

/// Whether `rect` lies inside `area` and clears every other panel.
pub fn fits(rect: Rect, area: Rect, others: &[Rect]) -> bool {
    rect.width > 0
        && rect.height > 0
        && rect.x >= area.x
        && rect.y >= area.y
        && rect.right() <= area.right()
        && rect.bottom() <= area.bottom()
        && !others.iter().any(|other| overlaps(rect, *other))
}

/// Moves the border named by `dir` one cell in that direction. The arrow
/// picks which edge to move: `Left` moves the left edge left (growing the
/// panel), `Right` moves the right edge right, and so on. When that edge is
/// locked by the terminal or a neighbour, the opposite edge moves the same
/// way instead, shrinking the panel. A panel at the top-right corner, for
/// example, grows leftwards with Shift+Left and shrinks from the left with
/// Shift+Right, because its right edge is pinned to the screen.
pub fn resize(rect: Rect, dir: Dir, area: Rect, others: &[Rect]) -> Rect {
    if rect.width == 0 || rect.height == 0 {
        return rect;
    }
    let grow = match dir {
        Dir::Left => Rect {
            x: rect.x.saturating_sub(1),
            width: rect.width.saturating_add(1),
            ..rect
        },
        Dir::Right => Rect {
            width: rect.width.saturating_add(1),
            ..rect
        },
        Dir::Up => Rect {
            y: rect.y.saturating_sub(1),
            height: rect.height.saturating_add(1),
            ..rect
        },
        Dir::Down => Rect {
            height: rect.height.saturating_add(1),
            ..rect
        },
    };
    let edge_is_free = match dir {
        Dir::Left => rect.x > area.x,
        Dir::Right => rect.right() < area.right(),
        Dir::Up => rect.y > area.y,
        Dir::Down => rect.bottom() < area.bottom(),
    };
    if edge_is_free
        && grow.width >= MIN_WIDTH
        && grow.height >= MIN_HEIGHT
        && fits(grow, area, others)
    {
        return grow;
    }

    // Named edge is locked: move the opposite edge in the same direction,
    // which shrinks the panel.
    let shrink = match dir {
        Dir::Left if rect.width > MIN_WIDTH => Rect {
            width: rect.width - 1,
            ..rect
        },
        Dir::Right if rect.width > MIN_WIDTH => Rect {
            x: rect.x + 1,
            width: rect.width - 1,
            ..rect
        },
        Dir::Up if rect.height > MIN_HEIGHT => Rect {
            height: rect.height - 1,
            ..rect
        },
        Dir::Down if rect.height > MIN_HEIGHT => Rect {
            y: rect.y + 1,
            height: rect.height - 1,
            ..rect
        },
        _ => rect,
    };
    if shrink.width >= MIN_WIDTH && shrink.height >= MIN_HEIGHT && fits(shrink, area, others) {
        shrink
    } else {
        rect
    }
}

/// Shifts `rect` by `(dx, dy)` cells, stopping if it would leave `area` or
/// overlap another panel.
pub fn move_rect(rect: Rect, dx: i16, dy: i16, area: Rect, others: &[Rect]) -> Rect {
    if rect.width == 0 || rect.height == 0 {
        return rect;
    }
    let x = (i32::from(rect.x) + i32::from(dx)).clamp(
        i32::from(area.x),
        i32::from(area.right().saturating_sub(rect.width)).max(i32::from(area.x)),
    );
    let y = (i32::from(rect.y) + i32::from(dy)).clamp(
        i32::from(area.y),
        i32::from(area.bottom().saturating_sub(rect.height)).max(i32::from(area.y)),
    );
    let candidate = Rect {
        x: x as u16,
        y: y as u16,
        ..rect
    };
    if fits(candidate, area, others) {
        candidate
    } else {
        rect
    }
}

/// Applies a mouse drag to a panel: moving when no edge is grabbed, resizing
/// the grabbed edges otherwise. `current` is kept when the new geometry would
/// be invalid, so a drag stops at neighbours and the terminal edge.
pub fn drag_rect(
    start: Rect,
    start_mouse: (u16, u16),
    mouse: (u16, u16),
    edges: Edges,
    area: Rect,
    others: &[Rect],
    current: Rect,
) -> Rect {
    if start.width == 0 || start.height == 0 {
        return current;
    }
    let dx = i32::from(mouse.0) - i32::from(start_mouse.0);
    let dy = i32::from(mouse.1) - i32::from(start_mouse.1);

    if edges.is_empty() {
        let x = (i32::from(start.x) + dx).clamp(
            i32::from(area.x),
            i32::from(area.right().saturating_sub(start.width)).max(i32::from(area.x)),
        );
        let y = (i32::from(start.y) + dy).clamp(
            i32::from(area.y),
            i32::from(area.bottom().saturating_sub(start.height)).max(i32::from(area.y)),
        );
        let candidate = Rect {
            x: x as u16,
            y: y as u16,
            ..start
        };
        return if fits(candidate, area, others) {
            candidate
        } else {
            current
        };
    }

    let mut left = i32::from(start.x);
    let mut right = i32::from(start.right());
    let mut top = i32::from(start.y);
    let mut bottom = i32::from(start.bottom());
    if edges.left {
        left += dx;
    }
    if edges.right {
        right += dx;
    }
    if edges.top {
        top += dy;
    }
    if edges.bottom {
        bottom += dy;
    }

    let min_w = i32::from(MIN_WIDTH.min(area.width));
    let min_h = i32::from(MIN_HEIGHT.min(area.height));
    if right - left < min_w {
        if edges.left {
            left = right - min_w;
        } else {
            right = left + min_w;
        }
    }
    if bottom - top < min_h {
        if edges.top {
            top = bottom - min_h;
        } else {
            bottom = top + min_h;
        }
    }

    let min_x = i32::from(area.x);
    let max_x = i32::from(area.right());
    let min_y = i32::from(area.y);
    let max_y = i32::from(area.bottom());
    if left < min_x {
        if edges.left && !edges.right {
            left = min_x;
        } else {
            left = min_x;
            right = right.max(left + min_w).min(max_x);
        }
    }
    if right > max_x {
        if edges.right && !edges.left {
            right = max_x;
        } else {
            right = max_x;
            left = left.min(right - min_w).max(min_x);
        }
    }
    if top < min_y {
        if edges.top && !edges.bottom {
            top = min_y;
        } else {
            top = min_y;
            bottom = bottom.max(top + min_h).min(max_y);
        }
    }
    if bottom > max_y {
        if edges.bottom && !edges.top {
            bottom = max_y;
        } else {
            bottom = max_y;
            top = top.min(bottom - min_h).max(min_y);
        }
    }

    if right <= left || bottom <= top {
        return current;
    }
    let candidate = Rect::new(
        left as u16,
        top as u16,
        (right - left) as u16,
        (bottom - top) as u16,
    );
    if fits(candidate, area, others) {
        candidate
    } else {
        current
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
            // Modules get two thirds of the height; the process table is
            // deliberately compact instead of swallowing the terminal.
            let rows =
                Layout::vertical([Constraint::Ratio(2, 3), Constraint::Ratio(1, 3)]).split(area);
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
    fn screen_body_fills_the_terminal() {
        let screen = screen(area());
        assert_eq!(screen.body, area());
    }

    #[test]
    fn resize_moves_the_named_edge_then_falls_back() {
        let area = Rect::new(0, 0, 40, 20);
        let rect = Rect::new(5, 5, 10, 6);
        assert_eq!(resize(rect, Dir::Left, area, &[]), Rect::new(4, 5, 11, 6));
        assert_eq!(resize(rect, Dir::Right, area, &[]), Rect::new(5, 5, 11, 6));
        assert_eq!(resize(rect, Dir::Up, area, &[]), Rect::new(5, 4, 10, 7));
        assert_eq!(resize(rect, Dir::Down, area, &[]), Rect::new(5, 5, 10, 7));

        // A pinned right edge turns Shift+Right into a shrink from the left.
        let top_right = Rect::new(30, 0, 10, 6);
        assert_eq!(
            resize(top_right, Dir::Right, area, &[]),
            Rect::new(31, 0, 9, 6)
        );
        // A pinned top edge turns Shift+Up into a shrink from the bottom.
        assert_eq!(
            resize(top_right, Dir::Up, area, &[]),
            Rect::new(30, 0, 10, 5)
        );
    }

    #[test]
    fn resize_and_move_stop_at_neighbours_and_edges() {
        let area = Rect::new(0, 0, 20, 10);
        let rect = Rect::new(1, 1, 10, 4);
        let neighbour = Rect::new(11, 1, 8, 4);
        // The neighbour blocks the right edge; the opposite edge shrinks.
        assert_eq!(
            resize(rect, Dir::Right, area, &[neighbour]),
            Rect::new(2, 1, 9, 4)
        );
        // Moving right is blocked; moving left/up works until the edge.
        assert_eq!(move_rect(rect, 1, 0, area, &[neighbour]), rect);
        let moved = move_rect(rect, -1, 0, area, &[neighbour]);
        assert_eq!(moved.x, 0);
        assert_eq!(move_rect(moved, -1, 0, area, &[neighbour]), moved);
        let moved = move_rect(rect, 0, -1, area, &[neighbour]);
        assert_eq!(moved.y, 0);
        // Growth stops at the terminal edge.
        let edge = Rect::new(10, 0, 10, 4);
        assert_eq!(resize(edge, Dir::Right, area, &[]), Rect::new(11, 0, 9, 4));
    }

    #[test]
    fn mouse_drag_moves_and_resizes_with_edges() {
        let area = Rect::new(0, 0, 30, 12);
        let start = Rect::new(5, 2, 10, 5);
        let moved = drag_rect(start, (8, 3), (11, 4), Edges::default(), area, &[], start);
        assert_eq!(moved, Rect::new(8, 3, 10, 5));

        let right = Edges {
            right: true,
            ..Edges::default()
        };
        let resized = drag_rect(start, (15, 4), (18, 4), right, area, &[], start);
        assert_eq!(resized, Rect::new(5, 2, 13, 5));

        let corner = Edges {
            left: true,
            top: true,
            ..Edges::default()
        };
        let resized = drag_rect(start, (5, 2), (3, 1), corner, area, &[], start);
        assert_eq!(resized, Rect::new(3, 1, 12, 6));

        // Shrinking below the minimum stops at MIN_WIDTH/MIN_HEIGHT.
        let too_small = drag_rect(
            start,
            (15, 7),
            (0, 0),
            Edges {
                right: true,
                bottom: true,
                ..Edges::default()
            },
            area,
            &[],
            start,
        );
        assert_eq!(too_small.width, MIN_WIDTH);
        assert_eq!(too_small.height, MIN_HEIGHT);
    }
}
