//! Application state: the latest metrics snapshot, panel composition and the
//! animation timelines.

use std::time::Duration;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::animator::Animator;
use crate::bars::{self, BarValues, Bars};
use crate::config::Config;
use crate::history::History;
use crate::layout::{self, Dir, Edges, Mode, PANEL_COUNT, Panel, PanelSet};
use crate::metrics::{Metrics, SystemSnapshot};
use crate::theme::Theme;
use crate::ui::{bar, cpu, frame, memory};

/// Sampling intervals cycled with `-` / `+`, in milliseconds.
pub const INTERVALS: [u64; 7] = [100, 200, 250, 500, 1000, 2000, 5000];

/// An in-progress mouse drag on one panel.
#[derive(Clone, Copy)]
struct Drag {
    panel: Panel,
    start_rect: Rect,
    start_mouse: (u16, u16),
    edges: Edges,
}

/// All mutable state of a kramatop session.
pub struct App {
    metrics: Box<dyn Metrics>,
    config: Config,
    snapshot: SystemSnapshot,
    animator: Animator,
    panels: PanelSet,
    /// Full terminal area, kept so key handling can re-tile without the UI.
    area: Rect,
    /// Layout tween endpoints and the rects of the current frame.
    from: [Rect; PANEL_COUNT],
    to: [Rect; PANEL_COUNT],
    rects: [Rect; PANEL_COUNT],
    /// Visibility at the last retarget, so only changed panels fade.
    visible: [bool; PANEL_COUNT],
    /// Smoothed bar values: previous/next targets and the current frame.
    bars: Bars,
    displayed: BarValues,
    /// User-arranged panel rects; `manual` switches off automatic tiling.
    manual: bool,
    manual_rects: [Rect; PANEL_COUNT],
    focused: Panel,
    drag: Option<Drag>,
    history: History,
    menu_open: bool,
    menu_index: usize,
    theme_index: usize,
    show_help: bool,
    quit: bool,
    since_sample: Duration,
}

impl App {
    pub fn new(mut metrics: Box<dyn Metrics>, config: Config) -> Self {
        let theme_index = config.theme_index;
        // The first snapshot is taken right away so the first frame has data.
        let snapshot = metrics.sample();

        let panels = PanelSet::default();
        let mut animator = Animator::new();
        // Panels visible at startup begin fully opaque; finish the fades now so
        // the first frame does not pop in.
        for panel in Panel::ALL {
            if panels.is_shown(panel) {
                animator.toggle_panel(panel, true);
            }
        }
        // The first frame starts with the initial panel focused and settled.
        animator.toggle_focus(Panel::Process, true);
        if config.animations {
            animator.restart_bars(config.interval);
        }
        animator.tick(Duration::from_secs(1));

        let mut visible = [false; PANEL_COUNT];
        for panel in Panel::ALL {
            visible[panel.index()] = panels.is_shown(panel);
        }

        let mut history = History::new();
        history.push(&snapshot);

        let bars = Bars::new(&snapshot);
        let mut displayed = BarValues::from_snapshot(&snapshot);
        bars.interpolate(1.0, &mut displayed);

        Self {
            metrics,
            config,
            snapshot,
            animator,
            panels,
            area: Rect::default(),
            from: [Rect::default(); PANEL_COUNT],
            to: [Rect::default(); PANEL_COUNT],
            rects: [Rect::default(); PANEL_COUNT],
            visible,
            bars,
            displayed,
            manual: false,
            manual_rects: [Rect::default(); PANEL_COUNT],
            focused: Panel::Process,
            drag: None,
            history,
            menu_open: false,
            menu_index: 0,
            theme_index,
            show_help: false,
            quit: false,
            since_sample: Duration::ZERO,
        }
    }

    /// Tells the app the terminal size; re-tiles or rescales the panels.
    pub fn resize(&mut self, area: Rect) {
        if self.area == area {
            return;
        }
        let first = self.area.width == 0 || self.area.height == 0;
        let old_body = layout::screen(self.area).body;
        self.area = area;
        let body = layout::screen(area).body;

        let mut manual_snap = self.manual;
        let target = if self.manual {
            self.scale_manual(old_body, body);
            if self.manual_valid(body) {
                self.manual_targets()
            } else {
                // Too small to keep the arrangement; fall back to tiling.
                self.manual = false;
                manual_snap = false;
                layout::tile(body, &self.panels)
            }
        } else {
            layout::tile(body, &self.panels)
        };

        if manual_snap {
            self.from = target;
            self.to = target;
            self.rects = target;
        } else {
            if first || !self.animator.is_running() {
                // Nothing to animate from: snap to the new tiling.
                self.from = target;
                self.rects = target;
            } else {
                // Mid-animation: continue from where the panels are.
                self.from = self.rects;
                self.animator.retarget_layout();
            }
            self.to = target;
            self.anchor_hidden();
            self.update_rects();
        }
    }

    /// Advances animations and samples metrics when the interval elapsed.
    pub fn tick(&mut self, dt: Duration) {
        if self.config.animations {
            self.animator.tick(dt);
        } else if self.animator.is_running() {
            // Without animations, jump straight to the end of any running
            // transition instead of playing it frame by frame.
            self.animator.tick(Duration::from_secs(1));
        }
        self.update_rects();
        self.update_display();

        self.since_sample += dt;
        if self.since_sample >= self.config.interval {
            self.snapshot = self.metrics.sample();
            self.history.push(&self.snapshot);
            self.since_sample = Duration::ZERO;
            self.bars.retarget(&self.displayed, &self.snapshot);
            if self.config.animations {
                self.animator.restart_bars(self.config.interval);
            }
            self.update_display();
        }
    }

    /// Recomputes the displayed bar values from the shared transition clock.
    fn update_display(&mut self) {
        let t = if self.config.animations {
            self.animator.bars()
        } else {
            1.0
        };
        self.bars.interpolate(t, &mut self.displayed);
    }

    /// Recomputes panel rects from the layout tween.
    fn update_rects(&mut self) {
        let t = if self.config.animations {
            self.animator.layout()
        } else {
            1.0
        };
        for index in 0..PANEL_COUNT {
            self.rects[index] = layout::lerp_rect(self.from[index], self.to[index], t);
        }
    }

    /// Collapses a hidden panel to a point at its last centre, so closing
    /// looks like shrinking in place instead of sliding to a corner.
    fn anchor_hidden(&mut self) {
        for index in 0..PANEL_COUNT {
            if self.to[index].width == 0 && self.to[index].height == 0 {
                let from = self.from[index];
                self.to[index] = Rect::new(from.x + from.width / 2, from.y + from.height / 2, 0, 0);
            }
        }
    }

    /// Re-tiles after a panel change, starting the animations from the
    /// current on-screen rects so mid-flight toggles never snap.
    fn retarget(&mut self) {
        let target = layout::tile(layout::screen(self.area).body, &self.panels);
        self.animate_to_targets(target);
    }

    /// Retargets to the user-arranged rects instead of the automatic tiling.
    fn retarget_manual(&mut self) {
        let target = self.manual_targets();
        self.animate_to_targets(target);
    }

    fn animate_to_targets(&mut self, target: [Rect; PANEL_COUNT]) {
        self.from = self.rects;
        self.to = target;
        self.anchor_hidden();
        self.animator.retarget_layout();

        for panel in Panel::ALL {
            let shown = self.panels.is_shown(panel);
            if shown != self.visible[panel.index()] {
                self.animator.toggle_panel(panel, shown);
                self.visible[panel.index()] = shown;
            }
        }
        self.metrics
            .set_gpu_active(self.panels.is_shown(Panel::Gpu));

        if !self.config.animations {
            self.animator.tick(Duration::from_secs(1));
        }
        self.update_rects();
    }

    fn body(&self) -> Rect {
        layout::screen(self.area).body
    }

    /// Target rects for the current panel set in manual mode.
    fn manual_targets(&self) -> [Rect; PANEL_COUNT] {
        let mut target = [Rect::default(); PANEL_COUNT];
        for panel in Panel::ALL {
            if self.panels.is_shown(panel) {
                target[panel.index()] = self.manual_rects[panel.index()];
            }
        }
        target
    }

    /// Rects of the other visible panels, used as obstacles.
    fn other_rects(&self, exclude: Panel) -> Vec<Rect> {
        Panel::ALL
            .iter()
            .copied()
            .filter(|panel| *panel != exclude && self.panels.is_shown(*panel))
            .map(|panel| self.manual_rects[panel.index()])
            .filter(|rect| rect.width > 0 && rect.height > 0)
            .collect()
    }

    /// Switches to manual layout, seeded from the current targets so the
    /// first resize or move starts from the tiled arrangement.
    fn begin_manual(&mut self) {
        if self.manual {
            return;
        }
        self.manual = true;
        for panel in Panel::ALL {
            self.manual_rects[panel.index()] = if self.panels.is_shown(panel) {
                self.to[panel.index()]
            } else {
                Rect::default()
            };
        }
        // Snap any running layout tween to its target.
        self.from = self.to;
        self.rects = self.to;
    }

    fn set_manual_rect(&mut self, panel: Panel, rect: Rect) {
        let old = self.manual_rects[panel.index()];
        let area = self.body();
        let mut rect = rect;
        // A resize at the terminal edge becomes a resize of the opposite
        // (internal) edge: the outer bound stays put and the neighbour takes
        // the space, so boxes still tile the whole screen. Moves are left
        // alone so a panel can leave the edge.
        let resizing = rect.width != old.width || rect.height != old.height;
        if resizing && old.right() == area.right() && rect.right() < old.right() {
            let shift = area.right() - rect.right();
            rect.x += shift;
        }
        if resizing && old.x == area.x && rect.x > old.x {
            let width = rect.width;
            rect.x = old.x;
            rect.width = width;
        }
        if resizing && old.bottom() == area.bottom() && rect.bottom() < old.bottom() {
            let shift = area.bottom() - rect.bottom();
            rect.y += shift;
        }
        if resizing && old.y == area.y && rect.y > old.y {
            let height = rect.height;
            rect.y = old.y;
            rect.height = height;
        }

        let mut rects = self.manual_rects;
        rects[panel.index()] = rect;
        // Panels in the same row share a height; panels in the same column
        // share a width. Resizing one edge resizes that whole strip.
        if rect.height != old.height {
            for other in Panel::ALL {
                if other == panel || !self.panels.is_shown(other) {
                    continue;
                }
                let sibling = rects[other.index()];
                if spans_overlap(sibling.y, sibling.bottom(), old.y, old.bottom()) {
                    rects[other.index()] = Rect {
                        y: rect.y,
                        height: rect.height,
                        ..sibling
                    };
                }
            }
        }
        if rect.width != old.width {
            for other in Panel::ALL {
                if other == panel || !self.panels.is_shown(other) {
                    continue;
                }
                let sibling = rects[other.index()];
                if spans_overlap(sibling.x, sibling.right(), old.x, old.right()) {
                    rects[other.index()] = Rect {
                        x: rect.x,
                        width: rect.width,
                        ..sibling
                    };
                }
            }
        }
        pack_rects(&mut rects, panel, old, rect, area, &self.panels);
        if !valid_rects(&rects, area, &self.panels) {
            return;
        }
        self.manual_rects = rects;
        let target = self.manual_targets();
        self.from = target;
        self.to = target;
        self.rects = target;
    }

    fn scale_manual(&mut self, from: Rect, to: Rect) {
        if from.width == 0 || from.height == 0 || to.width == 0 || to.height == 0 {
            return;
        }
        for panel in Panel::ALL {
            let rect = self.manual_rects[panel.index()];
            if rect.width == 0 || rect.height == 0 {
                continue;
            }
            let x = to.x as u32
                + rect.x.saturating_sub(from.x) as u32 * to.width as u32 / from.width as u32;
            let y = to.y as u32
                + rect.y.saturating_sub(from.y) as u32 * to.height as u32 / from.height as u32;
            let min_w = layout::MIN_WIDTH.min(to.width) as u32;
            let min_h = layout::MIN_HEIGHT.min(to.height) as u32;
            let w = (rect.width as u32 * to.width as u32 / from.width as u32)
                .max(min_w)
                .min(to.width as u32);
            let h = (rect.height as u32 * to.height as u32 / from.height as u32)
                .max(min_h)
                .min(to.height as u32);
            let x = x.min(to.right() as u32 - w);
            let y = y.min(to.bottom() as u32 - h);
            self.manual_rects[panel.index()] = Rect::new(x as u16, y as u16, w as u16, h as u16);
        }
    }

    fn manual_valid(&self, area: Rect) -> bool {
        valid_rects(&self.manual_rects, area, &self.panels)
    }

    /// Picks a spot for a newly shown panel in manual mode.
    fn place_manual(&mut self, panel: Panel) -> bool {
        let area = self.body();
        let others = self.other_rects(panel);
        let last = self.manual_rects[panel.index()];
        let tiled = layout::tile(area, &self.panels)[panel.index()];
        for candidate in [last, tiled] {
            if layout::fits(candidate, area, &others) {
                self.manual_rects[panel.index()] = candidate;
                return true;
            }
        }
        false
    }

    /// Moves focus and plays the title focus bar forward/backward.
    fn set_focus(&mut self, panel: Panel) {
        if self.focused == panel {
            return;
        }
        self.animator.toggle_focus(self.focused, false);
        self.animator.toggle_focus(panel, true);
        self.focused = panel;
    }

    fn ensure_focus(&mut self) {
        if self.panels.is_shown(self.focused) {
            return;
        }
        if let Some(panel) = Panel::ALL
            .iter()
            .copied()
            .find(|panel| self.panels.is_shown(*panel))
        {
            self.set_focus(panel);
        }
    }

    /// Handles a full key event so Ctrl-C and modifier combos can be
    /// recognised (raw mode stops the terminal from turning them into signals).
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.handle_modified_key(&key) {
            return;
        }
        self.handle_key(key.code);
    }

    /// Alt+arrows move focus, Shift+arrows resize and Shift+Alt+arrows move
    /// the focused panel. Returns whether the event was consumed.
    fn handle_modified_key(&mut self, key: &KeyEvent) -> bool {
        if self.menu_open || self.show_help {
            return false;
        }
        let dir = match key.code {
            KeyCode::Left => Dir::Left,
            KeyCode::Right => Dir::Right,
            KeyCode::Up => Dir::Up,
            KeyCode::Down => Dir::Down,
            _ => return false,
        };
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match (alt, shift) {
            (true, true) => self.step_focused(false, dir),
            (true, false) => self.focus_dir(dir),
            (false, true) => self.step_focused(true, dir),
            (false, false) => return false,
        }
        true
    }

    pub fn handle_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => self.quit = true,

            KeyCode::Char('m') | KeyCode::Char('M') => {
                self.menu_open = !self.menu_open;
                self.drag = None;
                self.animator.toggle_menu(self.menu_open);
            }

            KeyCode::Char('x') | KeyCode::Char('X') if !self.menu_open => {
                let panel = self.focused;
                self.close_panel(panel);
            }
            KeyCode::Char('r') | KeyCode::Char('R') if !self.menu_open => {
                self.reset_layout();
            }

            // Menu entries: `0` process, `1..=4` modules, `5..=8` graphs.
            KeyCode::Char(digit @ '0'..='9') => {
                self.apply_menu(digit as usize - '0' as usize);
            }

            // `+` refreshes faster (shorter interval), `-` slower.
            KeyCode::Char('+') | KeyCode::Char('=') => self.step_interval(true),
            KeyCode::Char('-') | KeyCode::Char('_') => self.step_interval(false),

            KeyCode::Char('h') | KeyCode::Char('H') | KeyCode::Char('?') | KeyCode::F(1) => {
                self.show_help = !self.show_help;
                self.drag = None;
                self.animator.toggle_help(self.show_help);
            }

            KeyCode::Char('t') | KeyCode::Char('T') => {
                self.theme_index = Theme::next_index(self.theme_index);
            }

            KeyCode::Char('g') | KeyCode::Char('G') => {
                self.config.graph_style = self.config.graph_style.next();
            }

            KeyCode::Esc => {
                if self.menu_open {
                    self.menu_open = false;
                    self.animator.toggle_menu(false);
                } else if self.show_help {
                    self.show_help = false;
                    self.animator.toggle_help(false);
                }
            }

            KeyCode::Up | KeyCode::Char('k') if self.menu_open => {
                let entries = layout::MENU_ENTRIES;
                self.menu_index = (self.menu_index + entries - 1) % entries;
            }
            KeyCode::Down | KeyCode::Char('j') if self.menu_open => {
                self.menu_index = (self.menu_index + 1) % layout::MENU_ENTRIES;
            }
            KeyCode::Enter if self.menu_open => {
                let index = self.menu_index;
                self.apply_menu(index);
            }
            KeyCode::Enter if !self.show_help => {
                let panel = self.focused;
                self.trigger_action(panel);
            }

            _ => {}
        }
    }

    /// Toggles the panel behind menu entry `index`, or cycles graph style.
    fn apply_menu(&mut self, index: usize) {
        if index == layout::GRAPH_STYLE_MENU {
            self.config.graph_style = self.config.graph_style.next();
            return;
        }
        let Some((panel, mode)) = Panel::from_menu(index) else {
            return;
        };
        let was_shown = self.panels.is_shown(panel);
        self.panels.toggle(panel, mode);
        let now_shown = self.panels.is_shown(panel);
        if was_shown && now_shown {
            // Detail <-> graph keeps the panel in place.
            return;
        }
        self.after_visibility(panel, was_shown, now_shown);
    }

    fn after_visibility(&mut self, panel: Panel, was_shown: bool, now_shown: bool) {
        if was_shown == now_shown {
            return;
        }
        if self.manual {
            if now_shown && !self.place_manual(panel) {
                // No free spot for the panel: fall back to automatic tiling.
                self.manual = false;
                self.retarget();
            } else {
                self.retarget_manual();
            }
        } else {
            self.retarget();
        }
        self.metrics
            .set_gpu_active(self.panels.is_shown(Panel::Gpu));
        if !now_shown && self.focused == panel {
            self.ensure_focus();
        }
    }

    /// Closes the panel, if it is visible.
    fn close_panel(&mut self, panel: Panel) {
        let Some(mode) = self.panels.mode(panel) else {
            return;
        };
        self.panels.toggle(panel, mode);
        self.after_visibility(panel, true, false);
    }

    /// Runs a panel's action button: module panels toggle detail/graph and
    /// the process table opens the menu.
    fn trigger_action(&mut self, panel: Panel) {
        let Some(mode) = self.panels.mode(panel) else {
            return;
        };
        if panel == Panel::Process {
            self.menu_open = true;
            self.animator.toggle_menu(true);
            return;
        }
        let target = match mode {
            Mode::Detail => Mode::Graph,
            Mode::Graph => Mode::Detail,
        };
        self.panels.toggle(panel, target);
    }

    /// Moves focus to the nearest visible panel in `dir`.
    fn focus_dir(&mut self, dir: Dir) {
        if !self.panels.is_shown(self.focused) {
            self.ensure_focus();
        }
        let current = self.rects[self.focused.index()];
        let cx = current.x as i32 * 2 + current.width as i32;
        let cy = current.y as i32 * 2 + current.height as i32;
        let mut best: Option<(i32, Panel)> = None;
        for panel in Panel::ALL {
            if panel == self.focused || !self.panels.is_shown(panel) {
                continue;
            }
            let rect = self.rects[panel.index()];
            let dx = rect.x as i32 * 2 + rect.width as i32 - cx;
            let dy = rect.y as i32 * 2 + rect.height as i32 - cy;
            let (primary, perpendicular, valid) = match dir {
                Dir::Left => (-dx, dy.abs(), dx < 0),
                Dir::Right => (dx, dy.abs(), dx > 0),
                Dir::Up => (-dy, dx.abs(), dy < 0),
                Dir::Down => (dy, dx.abs(), dy > 0),
            };
            if !valid {
                continue;
            }
            // Strongly prefer a panel on the same row/column, so a wide
            // panel below never wins a tie with a true horizontal neighbour.
            let score = primary + 4 * perpendicular;
            if best.is_none_or(|(current, _)| score < current) {
                best = Some((score, panel));
            }
        }
        if let Some((_, panel)) = best {
            self.set_focus(panel);
        }
    }

    /// Resizes or moves the focused panel by one cell.
    fn step_focused(&mut self, resize: bool, dir: Dir) {
        let panel = self.focused;
        if !self.panels.is_shown(panel) {
            return;
        }
        let current = if self.manual {
            self.manual_rects[panel.index()]
        } else {
            self.to[panel.index()]
        };
        let area = self.body();
        let mut others: Vec<Rect> = if self.manual {
            self.other_rects(panel)
        } else {
            Panel::ALL
                .iter()
                .copied()
                .filter(|other| *other != panel && self.panels.is_shown(*other))
                .map(|other| self.to[other.index()])
                .filter(|rect| rect.width > 0 && rect.height > 0)
                .collect()
        };
        // Both edges may move now (the arrow names one, with a fallback to
        // the opposite edge), so ignore neighbours on either side during the
        // fit test; set_manual_rect re-packs them afterwards.
        if resize {
            others.retain(|other| {
                let aligned = match dir {
                    Dir::Left | Dir::Right => {
                        spans_overlap(other.y, other.bottom(), current.y, current.bottom())
                    }
                    Dir::Up | Dir::Down => {
                        spans_overlap(other.x, other.right(), current.x, current.right())
                    }
                };
                !aligned
            });
        } else {
            others.retain(|other| {
                let blocked = match dir {
                    Dir::Right => {
                        other.x >= current.right()
                            && spans_overlap(other.y, other.bottom(), current.y, current.bottom())
                    }
                    Dir::Left => {
                        other.right() <= current.x
                            && spans_overlap(other.y, other.bottom(), current.y, current.bottom())
                    }
                    Dir::Down => {
                        other.y >= current.bottom()
                            && spans_overlap(other.x, other.right(), current.x, current.right())
                    }
                    Dir::Up => {
                        other.bottom() <= current.y
                            && spans_overlap(other.x, other.right(), current.x, current.right())
                    }
                };
                !blocked
            });
        }
        let next = if resize {
            layout::resize(current, dir, area, &others)
        } else {
            let (dx, dy) = match dir {
                Dir::Left => (-1, 0),
                Dir::Right => (1, 0),
                Dir::Up => (0, -1),
                Dir::Down => (0, 1),
            };
            layout::move_rect(current, dx, dy, area, &others)
        };
        if next == current {
            return;
        }
        self.begin_manual();
        self.set_manual_rect(panel, next);
    }

    fn reset_layout(&mut self) {
        self.manual = false;
        self.drag = None;
        self.retarget();
    }

    /// Handles a mouse event: clicks on buttons, focus and drag resize/move.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left)) {
            self.drag = None;
        }
        if self.menu_open || self.show_help {
            return;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.mouse_down(mouse.column, mouse.row);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                self.mouse_drag(mouse.column, mouse.row);
            }
            _ => {}
        }
    }

    fn mouse_down(&mut self, x: u16, y: u16) {
        let mut order = vec![self.focused];
        order.extend(
            Panel::ALL
                .iter()
                .copied()
                .filter(|panel| *panel != self.focused),
        );
        for panel in order {
            if !self.panels.is_shown(panel) {
                continue;
            }
            let rect = self.panel_rect(panel);
            if !contains(rect, x, y) {
                continue;
            }
            if frame::close_rect(rect).is_some_and(|close| contains(close, x, y)) {
                self.set_focus(panel);
                self.close_panel(panel);
                return;
            }
            if self
                .action_label(panel)
                .and_then(|label| frame::action_rect(rect, label))
                .is_some_and(|button| contains(button, x, y))
            {
                self.set_focus(panel);
                self.trigger_action(panel);
                return;
            }

            self.set_focus(panel);
            self.begin_manual();
            let rect = self.manual_rects[panel.index()];
            let left = x == rect.x;
            let right = x == rect.right().saturating_sub(1);
            let top = y == rect.y;
            let bottom = y == rect.bottom().saturating_sub(1);
            let edges = Edges {
                left,
                right,
                top: top && (left || right),
                bottom,
            };
            self.drag = Some(Drag {
                panel,
                start_rect: rect,
                start_mouse: (x, y),
                edges,
            });
            return;
        }
    }

    fn mouse_drag(&mut self, x: u16, y: u16) {
        let Some(drag) = self.drag else {
            return;
        };
        if !self.panels.is_shown(drag.panel) {
            self.drag = None;
            return;
        }
        let current = self.manual_rects[drag.panel.index()];
        let area = self.body();
        let dx = i32::from(x) - i32::from(drag.start_mouse.0);
        let dy = i32::from(y) - i32::from(drag.start_mouse.1);
        let start = drag.start_rect;
        let others: Vec<Rect> = self
            .other_rects(drag.panel)
            .into_iter()
            .filter(|other| {
                let grow_right = drag.edges.right
                    && dx > 0
                    && other.x >= start.right()
                    && spans_overlap(other.y, other.bottom(), start.y, start.bottom());
                let grow_left = drag.edges.left
                    && dx < 0
                    && other.right() <= start.x
                    && spans_overlap(other.y, other.bottom(), start.y, start.bottom());
                let grow_bottom = drag.edges.bottom
                    && dy > 0
                    && other.y >= start.bottom()
                    && spans_overlap(other.x, other.right(), start.x, start.right());
                let grow_top = drag.edges.top
                    && dy < 0
                    && other.bottom() <= start.y
                    && spans_overlap(other.x, other.right(), start.x, start.right());
                let move_side = drag.edges.is_empty()
                    && ((dx > 0
                        && other.x >= start.right()
                        && spans_overlap(other.y, other.bottom(), start.y, start.bottom()))
                        || (dx < 0
                            && other.right() <= start.x
                            && spans_overlap(other.y, other.bottom(), start.y, start.bottom()))
                        || (dy > 0
                            && other.y >= start.bottom()
                            && spans_overlap(other.x, other.right(), start.x, start.right()))
                        || (dy < 0
                            && other.bottom() <= start.y
                            && spans_overlap(other.x, other.right(), start.x, start.right())));
                !(grow_right || grow_left || grow_bottom || grow_top || move_side)
            })
            .collect();
        let next = layout::drag_rect(
            drag.start_rect,
            drag.start_mouse,
            (x, y),
            drag.edges,
            area,
            &others,
            current,
        );
        if next != current {
            self.set_manual_rect(drag.panel, next);
        }
    }

    /// Moves the sampling interval one step along [`INTERVALS`].
    fn step_interval(&mut self, faster: bool) {
        let current = self.config.interval.as_millis() as u64;
        let position = INTERVALS
            .iter()
            .position(|&ms| ms == current)
            .unwrap_or_else(|| {
                INTERVALS
                    .iter()
                    .position(|&ms| ms >= current)
                    .unwrap_or(INTERVALS.len() - 1)
            });
        let next = if faster {
            position.saturating_sub(1)
        } else {
            (position + 1).min(INTERVALS.len() - 1)
        };
        self.config.interval = Duration::from_millis(INTERVALS[next]);
        self.animator.retime_bars(self.config.interval);
    }

    pub fn quit(&self) -> bool {
        self.quit
    }

    pub fn snapshot(&self) -> &SystemSnapshot {
        &self.snapshot
    }

    pub fn animator(&self) -> &Animator {
        &self.animator
    }

    pub fn panels(&self) -> &PanelSet {
        &self.panels
    }

    pub fn panel_rect(&self, panel: Panel) -> Rect {
        self.rects[panel.index()]
    }

    /// Fade level of a panel, `0..=1`.
    pub fn panel_alpha(&self, panel: Panel) -> f32 {
        self.animator.panel(panel)
    }

    pub fn panel_mode(&self, panel: Panel) -> Option<Mode> {
        self.panels.mode(panel)
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn interval(&self) -> Duration {
        self.config.interval
    }

    pub fn graph_style(&self) -> crate::config::GraphStyle {
        self.config.graph_style
    }

    /// Smoothed bar values for the current frame.
    pub fn displayed(&self) -> &BarValues {
        &self.displayed
    }

    pub fn focused_panel(&self) -> Panel {
        self.focused
    }

    /// Eased progress of a panel's animated title focus bar.
    pub fn focus_progress(&self, panel: Panel) -> f32 {
        self.animator.focus(panel)
    }

    /// Label of the focused panel's contextual action button.
    pub fn action_label(&self, panel: Panel) -> Option<&'static str> {
        match (panel, self.panels.mode(panel)) {
            (Panel::Process, Some(_)) => Some("menu"),
            (_, Some(Mode::Detail)) => Some("graph"),
            (_, Some(Mode::Graph)) => Some("detail"),
            _ => None,
        }
    }

    pub fn menu_open(&self) -> bool {
        self.menu_open
    }

    pub fn menu_index(&self) -> usize {
        self.menu_index
    }

    pub fn show_help(&self) -> bool {
        self.show_help
    }

    pub fn theme(&self) -> Theme {
        Theme::from_index(self.theme_index)
    }

    /// The palette faded toward its background by `alpha` (`1` = unchanged).
    pub fn faded_theme(&self, alpha: f32) -> Theme {
        if alpha >= 1.0 {
            self.theme()
        } else {
            self.theme().faded(alpha)
        }
    }

    /// Cheap fingerprint of the visible state so unchanged frames are skipped.
    pub fn frame_signature(&self) -> u64 {
        let mut hash = Fnv::new();
        let snap = &self.snapshot;

        hash.u32(quantize_unit(snap.cpu.total));
        hash.u32(quantize_unit(snap.cpu.temp_c.unwrap_or(0.0) / 100.0));
        hash.u32(snap.cpu.cores.len() as u32);
        for &core in &snap.cpu.cores {
            hash.u32(quantize_unit(core));
        }
        hash.u32(snap.cpu.frequency_mhz);

        hash.u64(snap.memory.total);
        hash.u64(snap.memory.used);
        hash.u64(snap.memory.cached);
        hash.u64(snap.memory.swap_total);
        hash.u64(snap.memory.swap_used);

        for load in snap.load {
            hash.u32(quantize(load, 100.0));
        }

        hash.u64(snap.uptime_secs);
        hash.u64(snap.processes.len() as u64);
        for process in snap.processes.iter().take(64) {
            hash.u32(process.pid);
            hash.u32(quantize(process.cpu, 100.0));
            hash.u64(process.memory);
            hash.u32(process.state as u32);
            hash.str(&process.name);
        }

        hash.u32(quantize(snap.net.rx_rate, 1.0));
        hash.u32(quantize(snap.net.tx_rate, 1.0));
        hash.u32(snap.net.interfaces.len() as u32);
        for interface in &snap.net.interfaces {
            hash.str(&interface.name);
            hash.u64(interface.rx_total);
            hash.u64(interface.tx_total);
            hash.u32(quantize(interface.rx_rate, 1.0));
            hash.u32(quantize(interface.tx_rate, 1.0));
        }
        hash.u32(quantize_unit(snap.gpu.usage.unwrap_or(0.0)));
        hash.u32(u32::from(snap.gpu.available));
        hash.u64(snap.gpu.vram_used.unwrap_or(0));
        hash.u64(snap.gpu.vram_total.unwrap_or(0));
        hash.u32(snap.gpu.temp_c.unwrap_or(0));
        hash.u32(snap.gpu.freq_mhz.unwrap_or(0));
        hash.str(&snap.gpu.name);

        // Eased bar labels, colors and filled cells for the visible panels.
        self.hash_bars(&mut hash);
        hash.u64(self.history.generation());

        for panel in Panel::ALL {
            let mode = match self.panels.mode(panel) {
                Some(Mode::Detail) => 1,
                Some(Mode::Graph) => 2,
                None => 0,
            };
            hash.u32(mode);
            let rect = self.rects[panel.index()];
            hash.u32(u32::from(rect.x));
            hash.u32(u32::from(rect.y));
            hash.u32(u32::from(rect.width));
            hash.u32(u32::from(rect.height));
            hash.u32(quantize_unit(self.animator.panel(panel)));
            hash.u32(quantize_unit(self.animator.focus(panel)));
        }
        hash.u32(quantize_unit(self.animator.layout()));
        hash.u32(self.focused.index() as u32);

        hash.u32(u32::from(self.menu_open));
        hash.u32(self.menu_index as u32);
        hash.u32(quantize_unit(self.animator.menu()));
        hash.u64(self.config.interval.as_millis() as u64);
        hash.u32(self.config.graph_style as u32);
        hash.u64(self.theme_index as u64);
        hash.u32(u32::from(self.show_help));
        hash.u32(quantize_unit(self.animator.help()));

        hash.finish()
    }

    /// Hashes everything the eased bar widgets actually paint: labels,
    /// load color bands and filled cells at each panel's current width.
    fn hash_bars(&self, hash: &mut Fnv) {
        let values = &self.displayed;

        if self.panels.mode(Panel::Cpu) == Some(Mode::Detail) {
            let inner = panel_inner(self.rects[Panel::Cpu.index()]);
            if inner.width > 0 && inner.height > 0 {
                hash.u32(bars::percent(values.cpu_total));
                hash.u32(u32::from(bar::level_index(values.cpu_total)));

                let rows = inner.height.saturating_sub(1) as usize;
                if rows > 0 && !values.cpu_cores.is_empty() {
                    let count = values.cpu_cores.len().min(rows);
                    let label_w = cpu::digits(count.saturating_sub(1)).max(2);
                    let pct_w = if inner.width >= label_w + 1 + 4 { 4 } else { 0 };
                    let pct_x = inner.width.saturating_sub(pct_w);
                    let bar_x = label_w + 1;
                    let bar_width = pct_x.saturating_sub(bar_x);
                    for row in 0..count {
                        let value = cpu::row_value(&values.cpu_cores, rows, row);
                        hash.u32(bars::percent(value));
                        hash.u32(u32::from(bar::level_index(value)));
                        hash.u32(u32::from(bars::bar_steps(value, bar_width)));
                    }
                }
            }
        }

        if self.panels.mode(Panel::Ram) == Some(Mode::Detail) {
            let inner = panel_inner(self.rects[Panel::Ram.index()]);
            if inner.width > 0 && inner.height > 0 {
                let memory = &self.snapshot.memory;
                let entries = [
                    ("RAM", memory.used, memory.total, values.ram),
                    ("SWAP", memory.swap_used, memory.swap_total, values.swap),
                    ("CACHE", memory.cached, memory.total, values.cached),
                ];
                for (index, (name, used, total, value)) in entries.into_iter().enumerate() {
                    if index as u16 >= inner.height {
                        break;
                    }
                    let label_len = memory::entry_label_len(name, used, total, value);
                    let width = memory::entry_bar_width(inner.width, label_len);
                    hash.u32(bars::percent(value));
                    // Cached is drawn muted rather than by load band.
                    if name != "CACHE" {
                        hash.u32(u32::from(bar::level_index(value)));
                    }
                    hash.u32(u32::from(bars::bar_steps(value, width)));
                }
            }
        }

        if self.panels.mode(Panel::Gpu) == Some(Mode::Detail) {
            let inner = panel_inner(self.rects[Panel::Gpu.index()]);
            if inner.width > 0
                && inner.height > 0
                && self.snapshot.gpu.available
                && self.snapshot.gpu.usage.is_some()
            {
                let usage = values.gpu;
                hash.u32(bars::percent(usage));
                if inner.height > 1 {
                    let width = inner.width.saturating_sub(5);
                    hash.u32(u32::from(bars::bar_steps(usage, width)));
                }
            }
        }
    }
}

/// Whether two half-open spans share any cell.
fn spans_overlap(a0: u16, a1: u16, b0: u16, b1: u16) -> bool {
    a0 < b1 && b0 < a1
}

/// Moves a rect by a signed offset, clamped to valid `u16` coordinates.
fn shift_rect(rect: Rect, dx: i32, dy: i32) -> Rect {
    let clamp = |value: i32| value.clamp(0, i32::from(u16::MAX)) as u16;
    Rect {
        x: clamp(i32::from(rect.x) + dx),
        y: clamp(i32::from(rect.y) + dy),
        ..rect
    }
}

/// All visible rects are inside `area` and none overlap.
fn valid_rects(rects: &[Rect; PANEL_COUNT], area: Rect, panels: &PanelSet) -> bool {
    let mut placed: Vec<Rect> = Vec::new();
    for panel in Panel::ALL {
        if !panels.is_shown(panel) {
            continue;
        }
        let rect = rects[panel.index()];
        if !layout::fits(rect, area, &placed) {
            return false;
        }
        placed.push(rect);
    }
    true
}

fn return_horizontal(
    rect: Rect,
    x: u16,
    width: u16,
    rects: &mut [Rect; PANEL_COUNT],
    panel: Panel,
) {
    rects[panel.index()] = Rect { x, width, ..rect };
}

fn return_vertical(rect: Rect, y: u16, height: u16, rects: &mut [Rect; PANEL_COUNT], panel: Panel) {
    rects[panel.index()] = Rect { y, height, ..rect };
}

/// Shifts panels adjacent to `changed` into the space it freed or took, so
/// manual layouts stay gap-free. Panel order decides ties on cascades.
fn pack_rects(
    rects: &mut [Rect; PANEL_COUNT],
    changed: Panel,
    old: Rect,
    new: Rect,
    area: Rect,
    panels: &PanelSet,
) {
    let right_dx = i32::from(new.right()) - i32::from(old.right());
    let left_dx = i32::from(new.x) - i32::from(old.x);
    let bottom_dy = i32::from(new.bottom()) - i32::from(old.bottom());
    let top_dy = i32::from(new.y) - i32::from(old.y);
    let moved = new.width == old.width && new.height == old.height && (left_dx != 0 || top_dy != 0);

    for other in Panel::ALL {
        if other == changed || !panels.is_shown(other) {
            continue;
        }
        let rect = rects[other.index()];
        let y_overlap = spans_overlap(rect.y, rect.bottom(), old.y, old.bottom());
        let x_overlap = spans_overlap(rect.x, rect.right(), old.x, old.right());
        let mut dx = 0;
        let mut dy = 0;

        if moved {
            // Panels behind fill the vacated strip; panels ahead make room
            // by moving their near edge while keeping the far edge pinned.
            if left_dx > 0 && y_overlap && rect.x >= old.right() {
                let x = i32::from(rect.x) + left_dx;
                let width = i32::from(rect.right()) - x;
                if width >= i32::from(layout::MIN_WIDTH) {
                    return_horizontal(rect, x as u16, width as u16, &mut *rects, other);
                }
                continue;
            }
            if top_dy > 0 && x_overlap && rect.y >= old.bottom() {
                let y = i32::from(rect.y) + top_dy;
                let height = i32::from(rect.bottom()) - y;
                if height >= i32::from(layout::MIN_HEIGHT) {
                    return_vertical(rect, y as u16, height as u16, &mut *rects, other);
                }
                continue;
            }
            if left_dx != 0 && y_overlap {
                dx = left_dx;
            }
            if top_dy != 0 && x_overlap {
                dy = top_dy;
            }
        } else {
            // A resize changes the near edge of neighbours beyond it, while
            // their far edge stays put. That keeps rows and columns packed.
            if y_overlap {
                if right_dx != 0 && rect.x >= old.right() {
                    let x = (i32::from(rect.x) + right_dx).clamp(0, i32::from(u16::MAX));
                    let width = i32::from(rect.right()) - x;
                    if width >= i32::from(layout::MIN_WIDTH) {
                        return_horizontal(rect, x as u16, width as u16, &mut *rects, other);
                    }
                    continue;
                }
                if left_dx != 0 && rect.right() <= old.x {
                    let width = i32::from(rect.width) + left_dx;
                    if width >= i32::from(layout::MIN_WIDTH) {
                        return_horizontal(rect, rect.x, width as u16, &mut *rects, other);
                    }
                    continue;
                }
            }
            if x_overlap {
                if bottom_dy != 0 && rect.y >= old.bottom() {
                    let y = (i32::from(rect.y) + bottom_dy).clamp(0, i32::from(u16::MAX));
                    let height = i32::from(rect.bottom()) - y;
                    if height >= i32::from(layout::MIN_HEIGHT) {
                        return_vertical(rect, y as u16, height as u16, &mut *rects, other);
                    }
                    continue;
                }
                if top_dy != 0 && rect.bottom() <= old.y {
                    let height = i32::from(rect.height) + top_dy;
                    if height >= i32::from(layout::MIN_HEIGHT) {
                        return_vertical(rect, rect.y, height as u16, &mut *rects, other);
                    }
                    continue;
                }
            }
            continue;
        }
        if dx == 0 && dy == 0 {
            continue;
        }

        let candidate = shift_rect(rect, dx, dy);
        let others: Vec<Rect> = Panel::ALL
            .iter()
            .copied()
            .filter(|panel| *panel != other && panels.is_shown(*panel))
            .map(|panel| rects[panel.index()])
            .filter(|rect| rect.width > 0 && rect.height > 0)
            .collect();
        if layout::fits(candidate, area, &others) {
            rects[other.index()] = candidate;
        }
    }
}

/// Inner content area returned by `ui::frame::render` for `rect`.
fn panel_inner(rect: Rect) -> Rect {
    if rect.width < 3 || rect.height < 3 {
        return Rect::default();
    }
    Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width - 2,
        height: rect.height - 2,
    }
}

/// Converts a `0..=1` value to an 8-bit level.
fn quantize_unit(value: f32) -> u32 {
    (value.clamp(0.0, 1.0) * 255.0) as u32
}

fn contains(rect: Rect, x: u16, y: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && x >= rect.x
        && x < rect.right()
        && y >= rect.y
        && y < rect.bottom()
}

/// Scales a non-negative value (percent-like values may exceed 1).
fn quantize(value: f32, scale: f32) -> u32 {
    (value.max(0.0) * scale) as u32
}

/// Minimal FNV-1a hasher; no allocation and only integer work.
struct Fnv(u64);

impl Fnv {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn str(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.bytes(value.as_bytes());
    }

    fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::metrics::{CpuSnapshot, MemorySnapshot, ProcessInfo};

    const AREA: Rect = Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 40,
    };

    struct FakeMetrics {
        snapshot: SystemSnapshot,
        samples: Arc<Mutex<usize>>,
    }

    impl Metrics for FakeMetrics {
        fn sample(&mut self) -> SystemSnapshot {
            let mut count = self.samples.lock().unwrap();
            let mut snapshot = self.snapshot.clone();
            // Advance uptime so later samples are visibly different.
            snapshot.uptime_secs += *count as u64;
            *count += 1;
            snapshot
        }
    }

    fn fake_snapshot() -> SystemSnapshot {
        SystemSnapshot {
            cpu: CpuSnapshot {
                total: 0.5,
                cores: vec![0.25, 0.75],
                frequency_mhz: 2400,
                temp_c: None,
            },
            memory: MemorySnapshot {
                total: 8_000,
                used: 4_000,
                swap_total: 2_000,
                swap_used: 500,
                cached: 0,
            },
            load: [0.5, 0.25, 0.1],
            uptime_secs: 1234,
            processes: (0..3)
                .map(|i| ProcessInfo {
                    pid: 100 + i,
                    name: format!("proc{i}"),
                    cpu: i as f32 / 10.0,
                    memory: 1_000 * u64::from(i + 1),
                    state: 'S',
                })
                .collect(),
            ..Default::default()
        }
    }

    fn config() -> Config {
        Config {
            interval: Duration::from_millis(500),
            ..Config::default()
        }
    }

    fn make_app() -> (App, Arc<Mutex<usize>>) {
        let samples = Arc::new(Mutex::new(0));
        let metrics = FakeMetrics {
            snapshot: fake_snapshot(),
            samples: Arc::clone(&samples),
        };
        let mut app = App::new(Box::new(metrics), config());
        app.resize(AREA);
        (app, samples)
    }

    /// Runs the app long enough for every animation to finish.
    fn settle(app: &mut App) {
        for _ in 0..40 {
            app.tick(Duration::from_millis(16));
        }
    }

    #[test]
    fn new_samples_immediately_with_sensible_defaults() {
        let samples = Arc::new(Mutex::new(0));
        let metrics = FakeMetrics {
            snapshot: fake_snapshot(),
            samples: Arc::clone(&samples),
        };
        let app = App::new(Box::new(metrics), config());
        assert_eq!(*samples.lock().unwrap(), 1);
        assert_eq!(app.snapshot().uptime_secs, 1234);
        assert!(!app.menu_open());
        assert!(!app.show_help());
        assert!(!app.quit());
        assert_eq!(app.theme().name, "Nord");
        assert!(app.panels().is_shown(Panel::Process));
        assert!(app.panels().is_shown(Panel::Cpu));
        assert!(app.panels().is_shown(Panel::Ram));
        assert!(!app.panels().is_shown(Panel::Net));
        assert_eq!(app.interval(), Duration::from_millis(500));
        // Visible panels start fully opaque.
        assert_eq!(app.panel_alpha(Panel::Cpu), 1.0);
    }

    #[test]
    fn samples_only_after_the_interval() {
        let (mut app, samples) = make_app();

        app.tick(Duration::from_millis(250));
        assert_eq!(*samples.lock().unwrap(), 1);
        app.tick(Duration::from_millis(249));
        assert_eq!(*samples.lock().unwrap(), 1);
        app.tick(Duration::from_millis(1));
        assert_eq!(*samples.lock().unwrap(), 2);

        // Even far past the interval, a single tick samples at most once.
        app.tick(Duration::from_secs(5));
        assert_eq!(*samples.lock().unwrap(), 3);
    }

    #[test]
    fn number_keys_toggle_panels_and_modes() {
        let (mut app, _) = make_app();

        // 1 = networking detail.
        app.handle_key(KeyCode::Char('1'));
        assert_eq!(app.panel_mode(Panel::Net), Some(Mode::Detail));
        // 5 = networking graph switches the same panel in place.
        app.handle_key(KeyCode::Char('5'));
        assert_eq!(app.panel_mode(Panel::Net), Some(Mode::Graph));
        // 5 again hides it.
        app.handle_key(KeyCode::Char('5'));
        assert_eq!(app.panel_mode(Panel::Net), None);

        // 0 toggles the process table.
        app.handle_key(KeyCode::Char('0'));
        assert!(!app.panels().is_shown(Panel::Process));
        app.handle_key(KeyCode::Char('0'));
        assert!(app.panels().is_shown(Panel::Process));
    }

    #[test]
    fn closing_a_panel_frees_its_space() {
        let (mut app, _) = make_app();
        let before = app.panel_rect(Panel::Ram);
        app.handle_key(KeyCode::Char('4'));
        settle(&mut app);
        assert!(before.height > 0);
        assert_eq!(app.panel_rect(Panel::Ram).height, 0);
        // CPU takes the whole module row once RAM is gone.
        assert!(app.panel_rect(Panel::Cpu).width > before.width);
    }

    #[test]
    fn interval_keys_step_through_the_table() {
        let (mut app, _) = make_app();
        assert_eq!(app.interval(), Duration::from_millis(500));
        app.handle_key(KeyCode::Char('+'));
        assert_eq!(app.interval(), Duration::from_millis(250));
        app.handle_key(KeyCode::Char('+'));
        assert_eq!(app.interval(), Duration::from_millis(200));
        app.handle_key(KeyCode::Char('-'));
        assert_eq!(app.interval(), Duration::from_millis(250));
        // Saturates at the slowest step.
        for _ in 0..10 {
            app.handle_key(KeyCode::Char('-'));
        }
        assert_eq!(app.interval(), Duration::from_millis(5000));
    }

    #[test]
    fn menu_navigates_and_enters() {
        let (mut app, _) = make_app();
        assert!(!app.menu_open());

        app.handle_key(KeyCode::Char('m'));
        assert!(app.menu_open());
        assert_eq!(app.menu_index(), 0);
        app.handle_key(KeyCode::Down);
        assert_eq!(app.menu_index(), 1);
        app.handle_key(KeyCode::Up);
        assert_eq!(app.menu_index(), 0);
        // Wraps around to the graph-style entry.
        app.handle_key(KeyCode::Up);
        assert_eq!(app.menu_index(), layout::MENU_ENTRIES - 1);
        let style = app.graph_style();
        app.handle_key(KeyCode::Enter);
        assert_ne!(
            app.graph_style(),
            style,
            "style entry should cycle on Enter"
        );

        // A panel entry still toggles with Enter.
        app.handle_key(KeyCode::Down);
        assert_eq!(app.menu_index(), 0);
        app.handle_key(KeyCode::Enter);
        assert!(!app.panels().is_shown(Panel::Process));

        // Esc closes the menu.
        app.handle_key(KeyCode::Esc);
        assert!(!app.menu_open());
    }

    #[test]
    fn nine_cycles_graph_style_from_anywhere() {
        let (mut app, _) = make_app();
        let style = app.graph_style();
        app.handle_key(KeyCode::Char('9'));
        assert_ne!(app.graph_style(), style);
        assert_eq!(app.graph_style(), style.next());
    }

    #[test]
    fn help_keys_toggle_panel_and_escape_closes_it() {
        let (mut app, _) = make_app();

        app.handle_key(KeyCode::Char('h'));
        assert!(app.show_help());
        app.handle_key(KeyCode::Esc);
        assert!(!app.show_help());

        app.handle_key(KeyCode::Char('?'));
        assert!(app.show_help());
        app.handle_key(KeyCode::Char('?'));
        assert!(!app.show_help());
    }

    #[test]
    fn theme_keys_cycle_palettes() {
        let (mut app, _) = make_app();
        assert_eq!(app.theme().name, "Nord");
        app.handle_key(KeyCode::Char('t'));
        assert_eq!(app.theme().name, "Solarized");
        app.handle_key(KeyCode::Char('T'));
        assert_eq!(app.theme().name, "Mono");
        app.handle_key(KeyCode::Char('t'));
        assert_eq!(app.theme().name, "Nord");
    }

    #[test]
    fn graph_style_key_cycles_styles() {
        let (mut app, _) = make_app();
        assert_eq!(app.graph_style().name(), "braille");
        app.handle_key(KeyCode::Char('g'));
        assert_eq!(app.graph_style().name(), "eighths");
        for _ in 0..3 {
            app.handle_key(KeyCode::Char('g'));
        }
        assert_eq!(app.graph_style().name(), "braille");
    }

    #[test]
    fn quit_keys_set_the_flag() {
        for code in [KeyCode::Char('q'), KeyCode::Char('Q')] {
            let (mut app, _) = make_app();
            app.handle_key(code);
            assert!(app.quit(), "{code:?} should quit");
        }

        // Ctrl-C quits, but a plain `c` must not.
        let (mut app, _) = make_app();
        app.handle_key(KeyCode::Char('c'));
        assert!(!app.quit(), "plain c should not quit");
        app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.quit(), "Ctrl-C should quit");
    }

    #[test]
    fn signature_is_stable_until_something_visible_changes() {
        let (mut app, _) = make_app();
        settle(&mut app);
        let first = app.frame_signature();
        assert_eq!(first, app.frame_signature());

        app.tick(Duration::from_millis(16));
        assert_eq!(first, app.frame_signature(), "idle frames stay identical");

        app.handle_key(KeyCode::Char('t'));
        assert_ne!(first, app.frame_signature(), "theme change redraws");

        app.handle_key(KeyCode::Char('1'));
        assert_ne!(first, app.frame_signature(), "panel change redraws");

        // Mid-animation frames differ from the settled one.
        let mid = app.frame_signature();
        app.tick(Duration::from_millis(16));
        assert_ne!(mid, app.frame_signature());
    }

    #[test]
    fn resize_retiles_panels() {
        let (mut app, _) = make_app();
        let wide = app.panel_rect(Panel::Cpu);
        app.resize(Rect::new(0, 0, 80, 24));
        let narrow = app.panel_rect(Panel::Cpu);
        assert!(narrow.width < wide.width);
        assert!(narrow.height >= 1);
    }
    struct SequenceMetrics {
        snapshots: Vec<SystemSnapshot>,
        index: usize,
    }

    impl Metrics for SequenceMetrics {
        fn sample(&mut self) -> SystemSnapshot {
            let snapshot = self.snapshots[self.index.min(self.snapshots.len() - 1)].clone();
            self.index += 1;
            snapshot
        }
    }

    fn app_with(snapshots: Vec<SystemSnapshot>, config: Config) -> App {
        let mut app = App::new(
            Box::new(SequenceMetrics {
                snapshots,
                index: 0,
            }),
            config,
        );
        app.resize(AREA);
        app
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn click(app: &mut App, x: u16, y: u16) {
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    }

    #[test]
    fn alt_arrows_move_focus_between_visible_panels() {
        let (mut app, _) = make_app();
        assert_eq!(app.focused_panel(), Panel::Process);
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Ram);
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Process);
        // No panel below the bottom panel keeps focus put.
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Process);
    }

    #[test]
    fn alt_right_prefers_the_panel_in_the_same_row() {
        let (mut app, _) = make_app();
        app.resize(Rect::new(0, 0, 120, 30));
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Ram);
    }

    #[test]
    fn focus_change_animates_title_bars_in_both_directions() {
        let (mut app, _) = make_app();
        assert!((app.focus_progress(Panel::Process) - 1.0).abs() < 1e-3);
        assert_eq!(app.focus_progress(Panel::Cpu), 0.0);

        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        app.tick(Duration::from_millis(16));
        let draining = app.focus_progress(Panel::Process);
        let filling = app.focus_progress(Panel::Cpu);
        assert!(draining < 1.0 && draining > 0.0, "draining = {draining}");
        assert!(filling > 0.0 && filling < 1.0, "filling = {filling}");

        settle(&mut app);
        assert!(app.focus_progress(Panel::Process) < 1e-3);
        assert!((app.focus_progress(Panel::Cpu) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn shift_arrows_resize_the_focused_panel_with_limits() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        let before = app.panel_rect(Panel::Cpu);

        app.handle_key_event(key(KeyCode::Left, KeyModifiers::SHIFT));
        let narrower = app.panel_rect(Panel::Cpu);
        assert_eq!(narrower.width, before.width - 1);
        assert_eq!(narrower.x, before.x);

        // Growing back restores the original width.
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::SHIFT));
        assert_eq!(app.panel_rect(Panel::Cpu).width, before.width);

        // Shrinking height works; growing past the neighbour below is blocked.
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        let shorter = app.panel_rect(Panel::Cpu);
        assert_eq!(shorter.height, before.height - 1);
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(app.panel_rect(Panel::Cpu).height, before.height);
        // The process panel below makes room, so growth past the original
        // boundary is allowed.
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(app.panel_rect(Panel::Cpu).height, before.height + 1);
        // Never shrinks below the minimum size.
        for _ in 0..40 {
            app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        }
        assert_eq!(app.panel_rect(Panel::Cpu).height, layout::MIN_HEIGHT);
    }

    #[test]
    fn manual_resizes_close_gaps_between_neighbours() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        let cpu = app.panel_rect(Panel::Cpu);
        let ram = app.panel_rect(Panel::Ram);
        assert_eq!(ram.x, cpu.right(), "tiled panels should touch");

        // Shrinking the CPU's right edge pulls RAM left into the freed strip.
        app.handle_key_event(key(KeyCode::Left, KeyModifiers::SHIFT));
        let shrunk = app.panel_rect(Panel::Cpu);
        let moved = app.panel_rect(Panel::Ram);
        assert_eq!(shrunk.width, cpu.width - 1);
        assert_eq!(moved.x, shrunk.right(), "shrink must not leave a gap");
        assert_eq!(moved.width, ram.width + 1);

        // Growing it pushes RAM back, still without a gap.
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::SHIFT));
        assert_eq!(app.panel_rect(Panel::Cpu), cpu);
        assert_eq!(app.panel_rect(Panel::Ram), ram);
    }

    #[test]
    fn manual_moves_keep_panels_touching() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        app.handle_key_event(key(KeyCode::Left, KeyModifiers::SHIFT));
        let cpu = app.panel_rect(Panel::Cpu);
        let ram = app.panel_rect(Panel::Ram);
        assert_eq!(ram.x, cpu.right());

        // Moving right shifts the neighbour in the same direction, so the
        // old strip is not left empty.
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT | KeyModifiers::SHIFT));
        assert_eq!(app.panel_rect(Panel::Cpu).x, cpu.x + 1);
        assert_eq!(app.panel_rect(Panel::Ram).x, ram.x + 1);
        assert_eq!(
            app.panel_rect(Panel::Ram).x,
            app.panel_rect(Panel::Cpu).right()
        );
    }

    #[test]
    fn shift_alt_arrows_move_the_focused_panel_and_reset_tiles() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        let before = app.panel_rect(Panel::Cpu);
        // Moving into a neighbour shifts it instead of being blocked.
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT | KeyModifiers::SHIFT));
        assert_eq!(app.panel_rect(Panel::Cpu).x, before.x + 1);
        app.handle_key(KeyCode::Char('r'));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), before);

        // Free a row and a column, then shift the panel into the gap.
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        app.handle_key_event(key(KeyCode::Left, KeyModifiers::SHIFT));
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::ALT | KeyModifiers::SHIFT));
        let moved = app.panel_rect(Panel::Cpu);
        assert_eq!(moved.y, before.y + 1);
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT | KeyModifiers::SHIFT));
        let moved = app.panel_rect(Panel::Cpu);
        assert_eq!(moved.x, before.x + 1);

        // `r` goes back to the automatic tiling.
        app.handle_key(KeyCode::Char('r'));
        settle(&mut app);
        let (fresh, _) = make_app();
        assert_eq!(app.panel_rect(Panel::Cpu), fresh.panel_rect(Panel::Cpu));
    }

    #[test]
    fn x_closes_and_enter_runs_the_focused_action() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        let rect = app.panel_rect(Panel::Cpu);
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Detail));

        // Enter toggles detail -> graph in place.
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));
        assert_eq!(app.panel_rect(Panel::Cpu), rect);

        app.handle_key(KeyCode::Char('x'));
        assert_eq!(app.panel_mode(Panel::Cpu), None);
        assert_ne!(app.focused_panel(), Panel::Cpu);
    }

    #[test]
    fn mouse_clicks_buttons_focus_and_drag_panels() {
        let (mut app, _) = make_app();
        let cpu = app.panel_rect(Panel::Cpu);

        // Clicking the CPU interior focuses it.
        click(&mut app, cpu.x + 3, cpu.y + 2);
        assert_eq!(app.focused_panel(), Panel::Cpu);

        // Clicking the action button toggles detail -> graph.
        let label = app.action_label(Panel::Cpu).unwrap();
        let action = crate::ui::frame::action_rect(cpu, label).unwrap();
        click(&mut app, action.x + 1, action.y);
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));
        assert_eq!(app.panel_rect(Panel::Cpu), cpu);

        // Clicking [X] closes the panel.
        let rect = app.panel_rect(Panel::Cpu);
        let close = crate::ui::frame::close_rect(rect).unwrap();
        click(&mut app, close.x + 1, close.y);
        assert_eq!(app.panel_mode(Panel::Cpu), None);

        // Dragging RAM's left border right shrinks it.
        let ram = app.panel_rect(Panel::Ram);
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            ram.x,
            ram.y + 2,
        ));
        assert_eq!(app.focused_panel(), Panel::Ram);
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            ram.x + 2,
            ram.y + 2,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            ram.x + 2,
            ram.y + 2,
        ));
        let shrunk = app.panel_rect(Panel::Ram);
        assert_eq!(shrunk.x, ram.x + 2);
        assert_eq!(shrunk.width, ram.width - 2);

        // Dragging the interior moves the panel when space allows.
        let before = app.panel_rect(Panel::Ram);
        // Shrink the height first to open a gap below, then drag down.
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        let gap = app.panel_rect(Panel::Ram);
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            gap.x + 2,
            gap.y + 2,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            gap.x + 2,
            gap.y + 3,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            gap.x + 2,
            gap.y + 3,
        ));
        assert_eq!(app.panel_rect(Panel::Ram).y, gap.y + 1);
        assert_eq!(app.panel_rect(Panel::Ram).x, before.x);
    }

    #[test]
    fn bars_ease_to_new_samples_over_the_refresh_interval() {
        let first = fake_snapshot();
        let mut second = fake_snapshot();
        second.cpu.total = 0.9;
        second.cpu.cores = vec![0.9, 0.9];

        let mut app = app_with(vec![first, second.clone()], config());
        assert!((app.displayed().cpu_total - 0.5).abs() < 1e-6);

        // 500 ms sample interval: the new snapshot is taken and bars start
        // gliding from the old values.
        app.tick(Duration::from_millis(500));
        assert!(app.displayed().cpu_total <= 0.5001);
        app.tick(Duration::from_millis(250));
        let mid = app.displayed().cpu_total;
        assert!(mid > 0.5 && mid < 0.9, "mid = {mid}");
        app.tick(Duration::from_millis(250));
        assert!((app.displayed().cpu_total - 0.9).abs() < 1e-4);
    }

    #[test]
    fn faster_refresh_intervals_advance_bars_further() {
        let first = fake_snapshot();
        let mut second = fake_snapshot();
        second.cpu.total = 0.9;
        second.cpu.cores = vec![0.9, 0.9];

        let mut slow = app_with(
            vec![first.clone(), second.clone()],
            Config {
                interval: Duration::from_millis(1000),
                ..Config::default()
            },
        );
        let mut fast = app_with(
            vec![first, second],
            Config {
                interval: Duration::from_millis(250),
                ..Config::default()
            },
        );
        slow.tick(Duration::from_millis(1000));
        fast.tick(Duration::from_millis(250));
        slow.tick(Duration::from_millis(100));
        fast.tick(Duration::from_millis(100));
        assert!(fast.displayed().cpu_total > slow.displayed().cpu_total);
        assert!(slow.displayed().cpu_total < 0.9);
    }

    #[test]
    fn no_animation_snaps_bars_immediately() {
        let first = fake_snapshot();
        let mut second = fake_snapshot();
        second.cpu.total = 0.9;
        let mut app = app_with(
            vec![first, second],
            Config {
                animations: false,
                interval: Duration::from_millis(500),
                ..Config::default()
            },
        );
        app.tick(Duration::from_millis(500));
        assert!((app.displayed().cpu_total - 0.9).abs() < 1e-6);
    }

    #[test]
    fn signature_tracks_bar_cells_within_one_percent() {
        let (mut app, _) = make_app();
        let cpu = app.panel_rect(Panel::Cpu);
        let inner_width = cpu.width - 2;
        let rows = (cpu.height - 2).saturating_sub(1) as usize;
        let count = app.displayed.cpu_cores.len().min(rows);
        let label_w = crate::ui::cpu::digits(count.saturating_sub(1)).max(2);
        let pct_w = if inner_width >= label_w + 1 + 4 { 4 } else { 0 };
        let pct_x = inner_width.saturating_sub(pct_w);
        let bar_x = label_w + 1;
        let width = pct_x.saturating_sub(bar_x);
        assert!(width > 0, "test panel should draw core bars");

        // Find two values inside one displayed percent whose filled cell
        // count differs, so only the bar pixels actually change.
        let pair = (1..10_000).find_map(|step| {
            let a = step as f32 / 10_000.0;
            let b = (step + 1) as f32 / 10_000.0;
            (crate::bars::percent(a) == crate::bars::percent(b)
                && crate::ui::bar::level_index(a) == crate::ui::bar::level_index(b)
                && crate::bars::bar_steps(a, width) != crate::bars::bar_steps(b, width))
            .then_some((a, b))
        });
        let (a, b) = pair.expect("a bar boundary should fall inside a percent");

        app.displayed.cpu_cores[0] = a;
        let first = app.frame_signature();
        app.displayed.cpu_cores[0] = b;
        let second = app.frame_signature();
        assert_ne!(
            first, second,
            "a bar cell moving within one percent must dirty the frame"
        );
    }

    #[test]
    fn signature_covers_previously_missed_visible_fields() {
        let baseline = fake_snapshot();
        let mut renamed = baseline.clone();
        renamed.processes[0].name = "renamed".to_string();
        let mut faster = baseline.clone();
        faster.cpu.frequency_mhz = 3600;
        let mut netted = baseline.clone();
        netted.net.interfaces = vec![crate::metrics::NetInterface {
            name: "eth9".to_string(),
            rx_rate: 10.0,
            ..Default::default()
        }];

        let sig = |snapshot: SystemSnapshot| {
            let app = app_with(vec![snapshot], config());
            app.frame_signature()
        };
        let base = sig(baseline);
        assert_ne!(base, sig(renamed));
        assert_ne!(base, sig(faster));
        assert_ne!(base, sig(netted));
    }

    #[test]
    fn manual_layout_survives_a_terminal_resize() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        let before = app.panel_rect(Panel::Cpu);
        assert!(before.height > 20);
        app.resize(Rect::new(0, 0, 60, 20));
        let after = app.panel_rect(Panel::Cpu);
        assert!(after.height < before.height);
        assert!(after.width <= 60);
        assert!(after.y + after.height <= 20);
    }
}
