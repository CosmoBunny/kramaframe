//! Application state: the latest metrics snapshot, panel composition and the
//! animation timelines.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::animator::Animator;
use crate::bars::{self, BarValues, Bars};
use crate::config::{Config, Session};
use crate::history::History;
use crate::layout::{self, Dir, Edges, Mode, PANEL_COUNT, Panel, PanelSet, Tiling};
use crate::metrics::{Metrics, ProcessInfo, SystemSnapshot};
use crate::profile::{Profile, Section};
use crate::theme::Theme;
use crate::ui::{bar, cpu, frame, memory};

/// Smallest sibling area, as a share of the larger one, that `Alt+O` will
/// rotate: below this the split is too lopsided to transpose.
const ORIENTATION_MIN_SHARE: f32 = 0.6;

/// Longest animation step for one frame. A long idle wait (poll sleeping until
/// the next sample) must not fast-forward a freshly started transition.
const MAX_ANIMATION_STEP: Duration = Duration::from_millis(50);

/// Longest the bars take to reach a new sample. Like kramaviz's springs they
/// settle quickly, then the animation rests until the next sample instead of
/// being stretched over the whole refresh interval.
const BAR_ANIMATION_MAX: Duration = Duration::from_millis(250);

/// Redraw period used while only slow bar easing is animating (20 fps).
const SLOW_FRAME: Duration = Duration::from_millis(50);

/// Sampling intervals cycled with `-` / `+`, in milliseconds.
pub const INTERVALS: [u64; 7] = [100, 200, 250, 500, 1000, 2000, 5000];

/// Frame-rate steps offered by the menu.
pub const FPS_STEPS: [u32; 7] = [15, 30, 60, 90, 120, 144, 240];

/// Process rows sampled even when the panel is short, so sorting, search and
/// the scrollbar have a real window beyond the visible rows.
const PROCESS_SAMPLE_ROWS: usize = 64;

/// Process table sort keys, selected by the first letter of each header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessSort {
    Pid,
    Name,
    #[default]
    Cpu,
    Mem,
    State,
}

impl ProcessSort {
    /// Maps the first letter of a header (`P`, `N`, `C`, `M`, `S`) to its key.
    pub fn from_key(ch: char) -> Option<Self> {
        match ch.to_ascii_uppercase() {
            'P' => Some(ProcessSort::Pid),
            'N' => Some(ProcessSort::Name),
            'C' => Some(ProcessSort::Cpu),
            'M' => Some(ProcessSort::Mem),
            'S' => Some(ProcessSort::State),
            _ => None,
        }
    }

    /// Header column index, matching `ui::process::HEADERS`.
    pub fn index(self) -> usize {
        match self {
            ProcessSort::Pid => 0,
            ProcessSort::Name => 1,
            ProcessSort::Cpu => 2,
            ProcessSort::Mem => 3,
            ProcessSort::State => 4,
        }
    }

    /// Default direction when switching to this column.
    fn default_desc(self) -> bool {
        matches!(self, ProcessSort::Cpu | ProcessSort::Mem)
    }
}

/// An in-progress mouse drag on one panel.
#[derive(Clone, Copy)]
struct Drag {
    panel: Panel,
    start_mouse: (u16, u16),
    edges: Edges,
    /// Split ratios when the drag started, so mouse movement is absolute.
    base_x: Option<f32>,
    base_y: Option<f32>,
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
    /// Dynamic tiling tree; rects are always derived from it.
    tiling: Tiling,
    /// Whether the user (or a restored session) replaced the balanced tree.
    custom_layout: bool,
    /// Whether the session file needs a rewrite after a layout change.
    session_dirty: bool,
    /// Monotonic time since startup, used to place samples on graph axes.
    elapsed: Duration,
    /// Per-section timings collected for `--profile`.
    profile: Profile,
    focused: Panel,
    drag: Option<Drag>,
    history: History,
    menu_open: bool,
    menu_index: usize,
    theme_index: usize,
    show_help: bool,
    /// Whether the CPU graph's upper half shows frequency instead of usage.
    cpu_freq: bool,
    /// Process table order, filter, cursor and multi-selection.
    process_sort: ProcessSort,
    process_desc: bool,
    process_query: String,
    search_cursor: usize,
    search_open: bool,
    process_cursor: usize,
    /// Marked PIDs in the order they were selected.
    process_marks: Vec<u32>,
    /// PID the process monitor is following.
    monitor_pid: Option<u32>,
    /// Mount selected in the disk panel.
    disk_selected: usize,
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
            animator.restart_bars(config.interval.min(BAR_ANIMATION_MAX));
        }
        animator.tick(Duration::from_secs(1));

        let mut visible = [false; PANEL_COUNT];
        for panel in Panel::ALL {
            visible[panel.index()] = panels.is_shown(panel);
        }

        let mut history = History::new();
        history.push_at(&snapshot, 0);
        history.push_disk_usage(disk_usage(&snapshot.disk.storages, 0), 0);

        let bars = Bars::new(&snapshot);
        let mut displayed = BarValues::from_snapshot(&snapshot);
        bars.interpolate(1.0, &mut displayed);

        Self {
            metrics,
            config,
            snapshot,
            animator,
            tiling: Tiling::default_for(&panels, false),
            panels,
            area: Rect::default(),
            from: [Rect::default(); PANEL_COUNT],
            to: [Rect::default(); PANEL_COUNT],
            rects: [Rect::default(); PANEL_COUNT],
            visible,
            bars,
            displayed,
            custom_layout: false,
            session_dirty: false,
            elapsed: Duration::ZERO,
            profile: Profile::default(),
            focused: Panel::Process,
            drag: None,
            history,
            menu_open: false,
            menu_index: 0,
            theme_index,
            show_help: false,
            cpu_freq: false,
            process_sort: ProcessSort::default(),
            process_desc: ProcessSort::default().default_desc(),
            process_query: String::new(),
            search_cursor: 0,
            search_open: false,
            process_cursor: 0,
            process_marks: Vec::new(),
            monitor_pid: None,
            disk_selected: 0,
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
        self.area = area;
        let body = layout::screen(area).body;

        // Ratios are relative, so the same tree adapts to any terminal size.
        // The very first size also picks the narrow/wide default arrangement,
        // unless a session or the user already chose one.
        if first && !self.custom_layout {
            self.tiling = Tiling::default_for(&self.panels, body.width < 80);
        }
        self.tiling =
            self.tiling
                .reconcile_focused(&self.panels, body.width < 80, body, Some(self.focused));
        let target = self.tiling.rects(body);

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
        self.update_metrics_hints();
    }

    /// Advances animations and samples metrics when the interval elapsed.
    pub fn tick(&mut self, dt: Duration) {
        self.elapsed += dt;
        let start = self.start_timer();
        let animation_dt = dt.min(MAX_ANIMATION_STEP);
        if self.config.animations {
            self.animator.tick(animation_dt);
        } else if self.animator.is_running() {
            // Without animations, jump straight to the end of any running
            // transition instead of playing it frame by frame.
            self.animator.tick(Duration::from_secs(1));
        }
        self.finish_timer(Section::Animator, start);

        let start = self.start_timer();
        self.update_rects();
        self.finish_timer(Section::Layout, start);

        let start = self.start_timer();
        self.update_display();
        self.finish_timer(Section::Bars, start);

        self.since_sample += dt;
        if self.since_sample >= self.config.interval {
            let start = self.start_timer();
            self.snapshot = self.metrics.sample();
            self.history
                .push_at(&self.snapshot, self.elapsed.as_millis() as u64);
            if self.clamp_disk_selection() {
                self.history.reset_disk_usage();
            }
            let used = disk_usage(&self.snapshot.disk.storages, self.disk_selected);
            self.history
                .push_disk_usage(used, self.elapsed.as_millis() as u64);
            self.since_sample = Duration::ZERO;
            self.bars.retarget(&self.displayed, &self.snapshot);
            if self.config.animations {
                self.animator
                    .restart_bars(self.config.interval.min(BAR_ANIMATION_MAX));
            }
            self.update_display();
            self.clamp_process_cursor();
            self.push_monitor_sample();
            self.finish_timer(Section::Sample, start);
        }
    }

    /// Starts a section timer when `--profile` is on.
    fn start_timer(&self) -> Option<Instant> {
        self.config.profile.then(Instant::now)
    }

    fn finish_timer(&mut self, section: Section, start: Option<Instant>) {
        if let Some(start) = start {
            self.profile.record(section, start.elapsed());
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
        let body = self.body();
        self.tiling =
            self.tiling
                .reconcile_focused(&self.panels, body.width < 80, body, Some(self.focused));
        let target = self.tiling.rects(body);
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
        self.update_metrics_hints();

        if !self.config.animations {
            self.animator.tick(Duration::from_secs(1));
        }
        self.update_rects();
    }

    /// Tells the metrics backend what is on screen: hidden panels skip their
    /// probes and the process scan keeps a buffer of rows beyond the visible
    /// window for scrolling.
    fn update_metrics_hints(&mut self) {
        self.metrics
            .set_gpu_active(self.panels.is_shown(Panel::Gpu));
        self.metrics
            .set_disk_active(self.panels.is_shown(Panel::Disk));
        let process = self.panels.is_shown(Panel::Process);
        self.metrics.set_process_active(process);
        if process {
            let rows = panel_inner(self.to[Panel::Process.index()])
                .height
                .saturating_sub(1) as usize;
            self.metrics.set_process_rows(rows.max(PROCESS_SAMPLE_ROWS));
        }
    }

    fn body(&self) -> Rect {
        layout::screen(self.area).body
    }

    /// Moves focus and plays the title focus bar forward/backward.
    fn set_focus(&mut self, panel: Panel) {
        if self.focused == panel {
            return;
        }
        if self.search_open && panel != Panel::Process {
            self.close_search(true);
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
        if self.search_open {
            self.handle_search_key(&key);
            return;
        }
        if self.handle_modified_key(&key) {
            return;
        }
        self.handle_key(key.code);
    }

    /// Search input events. `Enter` closes the field and keeps the filter so
    /// the results can be selected; `Esc` and `Shift+M` cancel and clear it.
    fn handle_search_key(&mut self, key: &KeyEvent) {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if shift && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
            self.close_search(true);
            return;
        }
        match key.code {
            KeyCode::Esc => self.close_search(true),
            KeyCode::Enter => self.close_search(false),
            KeyCode::Left => {
                self.search_cursor = self.search_cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                let len = self.process_query.chars().count();
                self.search_cursor = (self.search_cursor + 1).min(len);
            }
            KeyCode::Home => self.search_cursor = 0,
            KeyCode::End => self.search_cursor = self.process_query.chars().count(),
            KeyCode::Backspace => {
                if self.search_cursor > 0 {
                    self.search_cursor -= 1;
                    let byte = self.search_byte_index();
                    self.process_query.remove(byte);
                    self.clamp_process_cursor();
                }
            }
            KeyCode::Delete => {
                if self.search_cursor < self.process_query.chars().count() {
                    let byte = self.search_byte_index();
                    self.process_query.remove(byte);
                    self.clamp_process_cursor();
                }
            }
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                let byte = self.search_byte_index();
                self.process_query.insert(byte, ch);
                self.search_cursor += 1;
                self.clamp_process_cursor();
            }
            _ => {}
        }
    }

    /// Byte offset of the search cursor in `process_query`.
    fn search_byte_index(&self) -> usize {
        self.process_query
            .char_indices()
            .nth(self.search_cursor)
            .map(|(index, _)| index)
            .unwrap_or(self.process_query.len())
    }

    /// Alt+arrows move focus, Shift+arrows resize and Shift+Alt+arrows move
    /// the focused panel. Returns whether the event was consumed.
    fn handle_modified_key(&mut self, key: &KeyEvent) -> bool {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        // Shift+M mirrors Esc for overlays, and otherwise selects the MEM
        // column when the process table has focus.
        if shift && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
            if self.menu_open {
                self.menu_open = false;
                self.animator.toggle_menu(false);
                return true;
            }
            if self.show_help {
                self.show_help = false;
                self.animator.toggle_help(false);
                return true;
            }
            if self.process_focused() {
                self.select_process_sort(ProcessSort::Mem);
                return true;
            }
        }
        if self.menu_open || self.show_help {
            return false;
        }
        if alt && !shift && matches!(key.code, KeyCode::Char('o') | KeyCode::Char('O')) {
            self.rotate_focused_panel();
            return true;
        }
        let dir = match key.code {
            KeyCode::Left => Dir::Left,
            KeyCode::Right => Dir::Right,
            KeyCode::Up => Dir::Up,
            KeyCode::Down => Dir::Down,
            _ => return false,
        };
        match (alt, shift) {
            (true, true) => self.step_focused(false, dir),
            (true, false) => self.focus_dir(dir),
            (false, true) => self.step_focused(true, dir),
            (false, false) => return false,
        }
        true
    }

    pub fn handle_key(&mut self, code: KeyCode) {
        // Every action button hints its first letter: `[f]req`,
        // `[d]etail`, `[g]raph`. Lowercase only, so `G` stays free for the
        // graph style.
        if let KeyCode::Char(ch) = code
            && !self.menu_open
            && !self.show_help
        {
            let panel = self.focused;
            let labels = self.action_labels(panel);
            if let Some(label) = labels.iter().copied().find(|label| label.starts_with(ch)) {
                self.run_action(panel, label);
                return;
            }
        }
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => self.quit = true,

            // `m` opens the menu, but while an overlay is open it behaves
            // like Esc and closes the topmost one.
            KeyCode::Char('m') => {
                if self.menu_open {
                    self.menu_open = false;
                    self.animator.toggle_menu(false);
                } else if self.show_help {
                    self.show_help = false;
                    self.animator.toggle_help(false);
                } else {
                    self.menu_open = true;
                    self.drag = None;
                    self.animator.toggle_menu(true);
                }
            }

            KeyCode::Char('x') | KeyCode::Char('X') if !self.menu_open => {
                let panel = self.focused;
                self.close_panel(panel);
            }
            KeyCode::Char('r') | KeyCode::Char('R') if !self.menu_open => {
                self.reset_layout();
            }

            // Panel keys: `1` CPU, `2` Process, `3` RAM, `4` Networking,
            // `5` Disk, `6` GPU. They toggle visibility and keep the mode.
            KeyCode::Char(digit @ '1'..='6') => {
                let panel = layout::MENU_PANELS[digit as usize - '1' as usize];
                self.toggle_panel(panel);
            }

            // `+` refreshes faster (shorter interval), `-` slower.
            KeyCode::Char('+') | KeyCode::Char('=') => self.step_interval(true),
            KeyCode::Char('-') | KeyCode::Char('_') => self.step_interval(false),

            KeyCode::Char('h') | KeyCode::Char('H') | KeyCode::Char('?') | KeyCode::F(1) => {
                self.show_help = !self.show_help;
                self.drag = None;
                self.animator.toggle_help(self.show_help);
            }

            // `f` opens the process search (the footer no longer carries a
            // menu button; `m` or `Esc` opens the menu).
            KeyCode::Char('f') | KeyCode::Char('F')
                if !self.menu_open && !self.show_help && self.process_focused() =>
            {
                self.open_search();
            }

            // First letter of a process header selects that column; pressing
            // it again flips the direction.
            KeyCode::Char(ch)
                if !self.menu_open
                    && !self.show_help
                    && self.process_focused()
                    && ProcessSort::from_key(ch).is_some() =>
            {
                if let Some(key) = ProcessSort::from_key(ch) {
                    self.select_process_sort(key);
                }
            }
            KeyCode::Up | KeyCode::Char('k')
                if !self.menu_open && !self.show_help && self.focused == Panel::Disk =>
            {
                self.move_disk_selection(-1);
            }
            KeyCode::Down | KeyCode::Char('j')
                if !self.menu_open && !self.show_help && self.focused == Panel::Disk =>
            {
                self.move_disk_selection(1);
            }
            KeyCode::Up | KeyCode::Char('k')
                if !self.menu_open
                    && !self.show_help
                    && (self.process_focused() || self.focused == Panel::Monitor) =>
            {
                self.move_process_cursor(-1);
            }
            KeyCode::Down | KeyCode::Char('j')
                if !self.menu_open
                    && !self.show_help
                    && (self.process_focused() || self.focused == Panel::Monitor) =>
            {
                self.move_process_cursor(1);
            }
            KeyCode::Char(' ')
                if !self.menu_open
                    && !self.show_help
                    && (self.process_focused() || self.focused == Panel::Monitor) =>
            {
                self.toggle_process_mark();
            }

            KeyCode::Char('t') | KeyCode::Char('T') => {
                self.theme_index = Theme::next_index(self.theme_index);
            }

            KeyCode::Char('G') => {
                self.config.graph_style = self.config.graph_style.next();
            }

            KeyCode::Esc => {
                if self.monitor_open() {
                    self.hide_monitor();
                } else if self.menu_open {
                    self.menu_open = false;
                    self.animator.toggle_menu(false);
                } else if self.show_help {
                    self.show_help = false;
                    self.animator.toggle_help(false);
                } else {
                    self.menu_open = true;
                    self.drag = None;
                    self.animator.toggle_menu(true);
                }
            }

            KeyCode::Left if self.menu_open => self.set_menu_mode(Mode::Detail),
            KeyCode::Right if self.menu_open => self.set_menu_mode(Mode::Graph),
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
            KeyCode::Enter
                if !self.show_help
                    && !self.menu_open
                    && matches!(self.focused, Panel::Process | Panel::Monitor) =>
            {
                self.toggle_monitor();
            }
            KeyCode::Enter if !self.show_help && self.focused != Panel::Process => {
                let panel = self.focused;
                self.trigger_action(panel);
            }

            _ => {}
        }
    }

    /// Runs the menu's Enter action: toggle the selected panel, or cycle the
    /// graph style, refresh interval or frame rate on the last rows.
    fn apply_menu(&mut self, index: usize) {
        match index {
            layout::GRAPH_STYLE_MENU => {
                self.config.graph_style = self.config.graph_style.next();
            }
            layout::REFRESH_MENU => self.step_interval(true),
            layout::FPS_MENU => self.step_fps(true),
            _ => {
                if let Some(panel) = Panel::from_menu(index) {
                    self.toggle_panel(panel);
                }
            }
        }
    }

    /// Shows or hides `panel`, keeping the mode it already had (detail when it
    /// was hidden). Used by the digit keys and the menu.
    fn toggle_panel(&mut self, panel: Panel) {
        let mode = self
            .panels
            .mode(panel)
            .or_else(|| panel.only_mode())
            .unwrap_or(Mode::Detail);
        let was_shown = self.panels.is_shown(panel);
        self.panels.toggle(panel, mode);
        let now_shown = self.panels.is_shown(panel);
        if was_shown == now_shown {
            return;
        }
        self.after_visibility(panel, was_shown, now_shown);
        // Opening a panel makes it the focused one, so it draws at full
        // brightness instead of as a faded background box.
        if now_shown {
            self.set_focus(panel);
        }
    }

    /// Menu `←`/`→`: open the selected panel in detail/graph, switch an
    /// already visible panel to that mode, or adjust a numeric row. The graph
    /// side is the "faster / higher" direction for refresh and FPS.
    fn set_menu_mode(&mut self, mode: Mode) {
        match self.menu_index {
            layout::GRAPH_STYLE_MENU => {
                self.config.graph_style = self.config.graph_style.next();
                return;
            }
            layout::REFRESH_MENU => {
                self.step_interval(mode == Mode::Graph);
                return;
            }
            layout::FPS_MENU => {
                self.step_fps(mode == Mode::Graph);
                return;
            }
            _ => {}
        }
        let Some(panel) = Panel::from_menu(self.menu_index) else {
            return;
        };
        if !panel.supports_mode(mode) {
            return;
        }
        let was_shown = self.panels.is_shown(panel);
        let previous = self.panels.mode(panel);
        if was_shown && previous == Some(mode) {
            return;
        }
        self.panels.set(panel, mode);
        self.session_dirty = true;
        if !was_shown {
            self.after_visibility(panel, false, true);
            self.set_focus(panel);
        }
    }

    fn after_visibility(&mut self, _panel: Panel, was_shown: bool, now_shown: bool) {
        if was_shown == now_shown {
            return;
        }
        // The monitor is a view of the process table, so it cannot outlive it.
        if !self.panels.is_shown(Panel::Process) && self.panels.is_shown(Panel::Monitor) {
            self.panels.toggle(Panel::Monitor, Mode::Detail);
            self.monitor_pid = None;
            self.history.reset_process_tracks();
        }
        self.custom_layout = true;
        self.session_dirty = true;
        self.retarget();
        self.metrics
            .set_gpu_active(self.panels.is_shown(Panel::Gpu));
        self.metrics
            .set_process_active(self.panels.is_shown(Panel::Process));
        self.metrics
            .set_disk_active(self.panels.is_shown(Panel::Disk));
        if !self.panels.is_shown(self.focused) {
            self.ensure_focus();
        }
        if !self.panels.is_shown(Panel::Process) && self.search_open {
            self.close_search(true);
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

    /// Runs a panel's primary (first) footer action. The process table has
    /// no footer action; the CPU graph's first action is `freq`.
    fn trigger_action(&mut self, panel: Panel) {
        if let Some(label) = self.action_labels(panel).first().copied() {
            self.run_action(panel, label);
        }
    }

    /// Runs one named footer action.
    fn run_action(&mut self, panel: Panel, label: &str) {
        match label {
            "freq" => self.cpu_freq = !self.cpu_freq,
            "graph" => self.set_panel_mode(panel, Mode::Graph),
            "detail" => self.set_panel_mode(panel, Mode::Detail),
            _ => {}
        }
    }

    /// Switches a visible panel between detail and graph in place.
    fn set_panel_mode(&mut self, panel: Panel, mode: Mode) {
        if self.panels.mode(panel).is_none() || !panel.supports_mode(mode) {
            return;
        }
        self.panels.set(panel, mode);
        self.session_dirty = true;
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

    /// Resizes or moves the focused panel by one cell. Resizing moves the
    /// shared split boundary; moving swaps the panel with its neighbour.
    fn step_focused(&mut self, resize: bool, dir: Dir) {
        let panel = self.focused;
        if !self.panels.is_shown(panel) {
            return;
        }
        let area = self.body();
        let changed = if resize {
            self.tiling.adjust_boundary(panel, dir, 1, area, None)
        } else if let Some(neighbor) = self.tiling.neighbor(panel, dir, area) {
            self.tiling.swap(panel, neighbor)
        } else {
            false
        };
        if changed {
            self.custom_layout = true;
            self.session_dirty = true;
            self.retarget();
        }
    }

    /// Flips the focused panel's split orientation when both sides are
    /// nearly equal in area (`Alt+O`).
    fn rotate_focused_panel(&mut self) {
        let area = self.body();
        if self
            .tiling
            .rotate_focused(self.focused, area, ORIENTATION_MIN_SHARE)
        {
            self.custom_layout = true;
            self.session_dirty = true;
            self.retarget();
        }
    }

    fn reset_layout(&mut self) {
        self.tiling = Tiling::default_for(&self.panels, self.body().width < 80);
        self.custom_layout = true;
        self.drag = None;
        self.session_dirty = true;
        self.retarget();
    }

    /// Handles a mouse event: clicks on buttons, focus and drag resize/move.
    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left))
            && let Some(drag) = self.drag.take()
            && drag.edges.is_empty()
        {
            self.swap_at(drag.panel, mouse.column, mouse.row);
        }
        if self.menu_open || self.show_help {
            return;
        }
        if !self.search_open
            && self.panels.is_shown(Panel::Process)
            && contains(self.rects[Panel::Process.index()], mouse.column, mouse.row)
        {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.move_process_cursor(3);
                    return;
                }
                MouseEventKind::ScrollUp => {
                    self.move_process_cursor(-3);
                    return;
                }
                _ => {}
            }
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
            let actions = self.action_labels(panel);
            if let Some((index, _)) = frame::action_rects(rect, actions)
                .into_iter()
                .find(|(_, button)| contains(*button, x, y))
            {
                self.set_focus(panel);
                self.run_action(panel, actions[index]);
                return;
            }

            self.set_focus(panel);
            let rect = self.panel_rect(panel);
            let area = self.body();
            // Only adjustable shared borders start a resize; a locked outer
            // edge behaves like the panel body (drag to swap).
            let left = x == rect.x && self.tiling.has_boundary(panel, Dir::Left, area);
            let right = x == rect.right().saturating_sub(1)
                && self.tiling.has_boundary(panel, Dir::Right, area);
            let top = y == rect.y && self.tiling.has_boundary(panel, Dir::Up, area);
            let bottom = y == rect.bottom().saturating_sub(1)
                && self.tiling.has_boundary(panel, Dir::Down, area);
            let edges = Edges {
                left,
                right,
                top: top && (left || right),
                bottom,
            };
            let base_x = if left {
                self.tiling.boundary_ratio(panel, Dir::Left, area)
            } else if right {
                self.tiling.boundary_ratio(panel, Dir::Right, area)
            } else {
                None
            };
            let base_y = if top {
                self.tiling.boundary_ratio(panel, Dir::Up, area)
            } else if bottom {
                self.tiling.boundary_ratio(panel, Dir::Down, area)
            } else {
                None
            };
            self.drag = Some(Drag {
                panel,
                start_mouse: (x, y),
                edges,
                base_x,
                base_y,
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
        let area = self.body();
        let dx = i32::from(x) - i32::from(drag.start_mouse.0);
        let dy = i32::from(y) - i32::from(drag.start_mouse.1);
        let mut changed = false;
        if drag.edges.left {
            changed |= self
                .tiling
                .adjust_boundary(drag.panel, Dir::Left, -dx, area, drag.base_x);
        }
        if drag.edges.right {
            changed |= self
                .tiling
                .adjust_boundary(drag.panel, Dir::Right, dx, area, drag.base_x);
        }
        if drag.edges.top {
            changed |= self
                .tiling
                .adjust_boundary(drag.panel, Dir::Up, -dy, area, drag.base_y);
        }
        if drag.edges.bottom {
            changed |= self
                .tiling
                .adjust_boundary(drag.panel, Dir::Down, dy, area, drag.base_y);
        }
        if changed {
            self.custom_layout = true;
            self.session_dirty = true;
            self.retarget();
        }
    }

    /// Swaps the dragged panel with whichever panel is under the cursor.
    fn swap_at(&mut self, panel: Panel, x: u16, y: u16) {
        let target = Panel::ALL.iter().copied().find(|other| {
            *other != panel
                && self.panels.is_shown(*other)
                && contains(self.panel_rect(*other), x, y)
        });
        if let Some(target) = target
            && self.tiling.swap(panel, target)
        {
            self.custom_layout = true;
            self.session_dirty = true;
            self.retarget();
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
        self.animator
            .retime_bars(self.config.interval.min(BAR_ANIMATION_MAX));
        self.session_dirty = true;
    }

    /// Moves the frame-rate cap one step along [`FPS_STEPS`].
    fn step_fps(&mut self, faster: bool) {
        let current = self.config.frame_rate;
        let position = FPS_STEPS
            .iter()
            .position(|&fps| fps == current)
            .unwrap_or_else(|| {
                FPS_STEPS
                    .iter()
                    .position(|&fps| fps >= current)
                    .unwrap_or(FPS_STEPS.len() - 1)
            });
        let next = if faster {
            (position + 1).min(FPS_STEPS.len() - 1)
        } else {
            position.saturating_sub(1)
        };
        self.config.frame_rate = FPS_STEPS[next];
        self.session_dirty = true;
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

    /// Mount selected in the disk panel.
    pub fn disk_selected(&self) -> usize {
        self.disk_selected
    }

    /// The storage device the disk panel is showing, if any.
    pub fn selected_storage(&self) -> Option<&crate::metrics::DiskStorage> {
        let storages = &self.snapshot.disk.storages;
        let index = self.disk_selected.min(storages.len().saturating_sub(1));
        storages.get(index)
    }

    pub fn interval(&self) -> Duration {
        self.config.interval
    }

    /// Current frame-rate cap.
    pub fn frame_rate(&self) -> u32 {
        self.config.frame_rate
    }

    /// Frame period implied by the `--fps` cap.
    pub fn frame_period(&self) -> Duration {
        Duration::from_secs_f64(1.0 / f64::from(self.config.frame_rate.max(1)))
    }

    /// How long the event loop may sleep before the next useful frame: the
    /// next animation frame while something animates, otherwise the next
    /// metrics sample (nothing can change in between).
    /// Records a section timed outside the app (draw, signature, input).
    pub fn record_profile(&mut self, section: Section, elapsed: Duration) {
        if self.config.profile {
            self.profile.record(section, elapsed);
        }
    }

    /// Formatted `--profile` report, or `None` when profiling is off.
    pub fn profile_report(&self, context: &str, elapsed: Duration) -> Option<String> {
        self.config
            .profile
            .then(|| self.profile.report(context, elapsed))
    }

    /// Whether animation transitions are enabled.
    pub fn animations(&self) -> bool {
        self.config.animations
    }

    pub fn poll_timeout(&self, elapsed: Duration, frame: Duration) -> Duration {
        if self.animator.is_running() {
            // Only bars are easing: a slower redraw is visually identical and
            // saves most of the animation's framebuffer work. Fast refreshes
            // keep the full rate because each tween is short.
            let frame = if !self.animator.needs_full_rate()
                && self.config.interval >= Duration::from_millis(250)
            {
                frame.max(SLOW_FRAME)
            } else {
                frame
            };
            frame.checked_sub(elapsed).unwrap_or(Duration::ZERO)
        } else {
            self.config.interval.saturating_sub(self.since_sample)
        }
    }

    pub fn graph_style(&self) -> crate::config::GraphStyle {
        self.config.graph_style
    }

    /// Whether any animation timeline is still running.
    pub fn is_animating(&self) -> bool {
        self.animator.is_running()
    }

    /// Smoothed bar values for the current frame.
    pub fn displayed(&self) -> &BarValues {
        &self.displayed
    }

    pub fn focused_panel(&self) -> Panel {
        self.focused
    }

    /// Snapshot of the layout for the session file.
    pub fn session(&self) -> Session {
        Session {
            panels: self.panels.clone(),
            tiling: self.tiling.clone(),
            focused: self.focused,
            graph_style: self.config.graph_style,
            interval_ms: self.config.interval.as_millis() as u64,
            frame_rate: self.config.frame_rate,
        }
    }

    /// Restores a saved session; invalid layouts fall back to the default.
    pub fn restore_session(&mut self, session: Session) {
        self.panels = session.panels;
        self.config.graph_style = session.graph_style;
        self.config.interval = Duration::from_millis(session.interval_ms.max(50));
        self.animator
            .retime_bars(self.config.interval.min(BAR_ANIMATION_MAX));
        self.config.frame_rate = session.frame_rate.clamp(1, 240);
        self.tiling = if session.tiling.matches(&self.panels) {
            session.tiling
        } else {
            Tiling::default_for(&self.panels, self.body().width < 80)
        };
        self.focused = if self.panels.is_shown(session.focused) {
            session.focused
        } else {
            self.panels
                .entries()
                .first()
                .map(|(panel, _)| *panel)
                .unwrap_or(Panel::Process)
        };

        // Settle fades at the restored visibility and swap the focus bar from
        // the startup panel to the restored one without a visible transition.
        for panel in Panel::ALL {
            let shown = self.panels.is_shown(panel);
            self.animator.toggle_panel(panel, shown);
            self.visible[panel.index()] = shown;
            self.animator.toggle_focus(panel, panel == self.focused);
        }
        self.animator.tick(Duration::from_secs(1));
        self.custom_layout = true;
        self.metrics
            .set_process_active(self.panels.is_shown(Panel::Process));
        self.metrics
            .set_disk_active(self.panels.is_shown(Panel::Disk));

        // Draw the restored arrangement immediately instead of tweening from
        // whatever was on screen before the session was loaded.
        let target = self.tiling.rects(self.body());
        self.from = target;
        self.to = target;
        self.rects = target;
        self.session_dirty = false;
    }

    /// Returns whether the session changed since the last save.
    pub fn take_session_dirty(&mut self) -> bool {
        std::mem::take(&mut self.session_dirty)
    }

    /// Eased progress of a panel's animated title focus bar.
    pub fn focus_progress(&self, panel: Panel) -> f32 {
        self.animator.focus(panel)
    }

    /// Whether the CPU graph's upper half shows clock speed instead of usage.
    pub fn cpu_freq_view(&self) -> bool {
        self.cpu_freq
    }

    /// Whether the process table is focused and visible.
    pub fn process_focused(&self) -> bool {
        self.focused == Panel::Process && self.panels.is_shown(Panel::Process)
    }

    /// Active process sort column and whether it runs descending.
    pub fn process_sort(&self) -> (ProcessSort, bool) {
        (self.process_sort, self.process_desc)
    }

    /// Whether the search field is capturing keys.
    pub fn search_open(&self) -> bool {
        self.search_open
    }

    /// Current search text.
    pub fn search_query(&self) -> &str {
        &self.process_query
    }

    /// Search reveal progress: 0 hidden, 1 fully revealed with the text shown.
    pub fn search_progress(&self) -> f32 {
        self.animator.search()
    }

    /// Caret position within the search query, as a character index.
    pub fn search_cursor(&self) -> usize {
        self.search_cursor
    }

    /// Row index of the process table cursor.
    pub fn process_cursor(&self) -> usize {
        self.process_cursor
    }

    /// PIDs marked with `Space`, in selection order.
    pub fn process_marks(&self) -> &[u32] {
        &self.process_marks
    }

    /// Processes in the current order after applying the search filter.
    pub fn visible_processes(&self) -> Vec<&ProcessInfo> {
        let query = self.process_query.trim().to_ascii_lowercase();
        let numeric = !query.is_empty() && query.chars().all(|ch| ch.is_ascii_digit());
        let mut rows: Vec<&ProcessInfo> = self
            .snapshot
            .processes
            .iter()
            .filter(|process| {
                if query.is_empty() {
                    return true;
                }
                (numeric && process.pid.to_string().contains(&query))
                    || process.name.to_ascii_lowercase().contains(&query)
            })
            .collect();
        let key = self.process_sort;
        rows.sort_by(|a, b| {
            let order = match key {
                ProcessSort::Pid => a.pid.cmp(&b.pid),
                ProcessSort::Name => a
                    .name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase()),
                ProcessSort::Cpu => a.cpu.total_cmp(&b.cpu),
                ProcessSort::Mem => a.memory.cmp(&b.memory),
                ProcessSort::State => a.state.cmp(&b.state),
            };
            if self.process_desc {
                order.reverse()
            } else {
                order
            }
        });
        rows
    }

    /// Selects a sort column, flipping direction when it is already active.
    fn select_process_sort(&mut self, key: ProcessSort) {
        if key == self.process_sort {
            self.process_desc = !self.process_desc;
        } else {
            self.process_sort = key;
            self.process_desc = key.default_desc();
        }
        self.process_cursor = 0;
        self.sync_monitor_target();
    }

    /// Moves the process cursor by `delta`, clamped to the visible rows.
    fn move_process_cursor(&mut self, delta: isize) {
        let len = self.visible_processes().len();
        if len == 0 {
            self.process_cursor = 0;
            return;
        }
        let last = (len - 1) as isize;
        self.process_cursor = (self.process_cursor as isize + delta).clamp(0, last) as usize;
        self.sync_monitor_target();
    }

    /// Marks or unmarks the process under the cursor.
    fn toggle_process_mark(&mut self) {
        let pid = self
            .visible_processes()
            .get(self.process_cursor)
            .map(|process| process.pid);
        if let Some(pid) = pid {
            if let Some(position) = self.process_marks.iter().position(|marked| *marked == pid) {
                self.process_marks.remove(position);
            } else {
                self.process_marks.push(pid);
            }
            self.sync_monitor_target();
        }
    }

    /// Keeps the disk selection inside the mount list; returns whether it
    /// moved because the list shrank or grew.
    fn clamp_disk_selection(&mut self) -> bool {
        let len = self.snapshot.disk.storages.len();
        let max = len.saturating_sub(1);
        let before = self.disk_selected;
        self.disk_selected = self.disk_selected.min(max);
        before != self.disk_selected
    }

    fn move_disk_selection(&mut self, delta: isize) {
        let len = self.snapshot.disk.storages.len();
        if len == 0 {
            return;
        }
        let current = self.disk_selected.min(len - 1);
        let next = (current as isize + delta).clamp(0, len as isize - 1) as usize;
        if next != self.disk_selected {
            self.disk_selected = next;
            self.history.reset_disk_usage();
        }
    }

    fn clamp_process_cursor(&mut self) {
        let len = self.visible_processes().len();
        self.process_cursor = if len == 0 {
            0
        } else {
            self.process_cursor.min(len - 1)
        };
        self.sync_monitor_target();
    }

    /// Process under the table cursor.
    pub fn selected_process(&self) -> Option<&ProcessInfo> {
        self.visible_processes().get(self.process_cursor).copied()
    }

    /// Up to four processes the monitor charts: the marked rows in selection
    /// order, or the cursor row when nothing is marked.
    pub fn monitor_processes(&self) -> Vec<&ProcessInfo> {
        let mut out: Vec<&ProcessInfo> = Vec::new();
        for pid in &self.process_marks {
            if let Some(process) = self.snapshot.processes.iter().find(|p| p.pid == *pid) {
                out.push(process);
                if out.len() == 4 {
                    break;
                }
            }
        }
        if out.is_empty()
            && let Some(process) = self.selected_process()
        {
            out.push(process);
        }
        out
    }

    /// Keeps the monitor pointed at the selected row, resetting its history
    /// when the selection changes.
    fn sync_monitor_target(&mut self) {
        if !self.monitor_open() {
            return;
        }
        let pids: Vec<u32> = self.monitor_processes().iter().map(|p| p.pid).collect();
        self.monitor_pid = pids.first().copied();
        if self.history.sync_process_tracks(&pids) {
            // Seed the fresh series with the current sample so the graph is
            // not empty until the next metrics tick.
            self.push_monitor_sample();
        }
    }

    /// Whether the monitor panel is on screen.
    pub fn monitor_open(&self) -> bool {
        self.panels.is_shown(Panel::Monitor)
    }

    /// Opens or closes the monitor panel for the selected process.
    fn toggle_monitor(&mut self) {
        if self.monitor_open() {
            self.hide_monitor();
            return;
        }
        let Some(pid) = self.monitor_processes().first().map(|process| process.pid) else {
            return;
        };
        self.panels.set(Panel::Monitor, Mode::Detail);
        self.monitor_pid = Some(pid);
        self.history.reset_process_tracks();
        self.after_visibility(Panel::Monitor, false, true);
        // Sync seeds the new tracks with the current sample.
        self.sync_monitor_target();
        self.set_focus(Panel::Monitor);
    }

    /// Hides the monitor panel and drops its history.
    fn hide_monitor(&mut self) {
        if !self.monitor_open() {
            return;
        }
        self.panels.toggle(Panel::Monitor, Mode::Detail);
        self.monitor_pid = None;
        self.history.reset_process_tracks();
        self.after_visibility(Panel::Monitor, true, false);
    }

    /// Pushes the monitored process's current CPU and memory into history.
    fn push_monitor_sample(&mut self) {
        if !self.monitor_open() {
            return;
        }
        let now = self.elapsed.as_millis() as u64;
        let samples: Vec<(u32, f32, u64)> = self
            .monitor_processes()
            .iter()
            .map(|process| (process.pid, process.cpu / 100.0, process.memory))
            .collect();
        if !samples.is_empty() {
            self.history.push_process_samples(&samples, now);
        }
    }

    fn open_search(&mut self) {
        if !self.process_focused() {
            return;
        }
        self.search_open = true;
        self.search_cursor = self.process_query.chars().count();
        self.drag = None;
        self.animator.toggle_search(true);
    }

    /// Closes the field. `clear` drops the filter text (cancel); otherwise
    /// the query stays applied so the table can select among the results.
    fn close_search(&mut self, clear: bool) {
        if clear {
            self.process_query.clear();
            self.search_cursor = 0;
        }
        self.search_open = false;
        self.animator.toggle_search(false);
        self.clamp_process_cursor();
    }

    /// Label of the focused panel's contextual action button.
    pub fn action_labels(&self, panel: Panel) -> &'static [&'static str] {
        match (panel, self.panels.mode(panel)) {
            // The process table has no footer action: `f` searches and the
            // menu opens with `m` or `Esc`.
            (Panel::Process, Some(_)) => &[],
            (Panel::Monitor, Some(_)) => &[],
            (Panel::Cpu, Some(Mode::Graph)) => &["freq"],
            (_, Some(Mode::Detail)) => &["graph"],
            (_, Some(Mode::Graph)) => &["detail"],
            _ => &[],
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
        hash.u32(quantize(snap.disk.read_rate, 1.0));
        hash.u32(quantize(snap.disk.write_rate, 1.0));
        hash.u32(snap.disk.storages.len() as u32);
        for storage in snap.disk.storages.iter().take(16) {
            hash.str(&storage.name);
            hash.u64(storage.total);
            hash.u64(storage.used);
            hash.u64(storage.avail);
            hash.u32(storage.mounts as u32);
        }
        hash.u32(snap.disk.health.len() as u32);
        for health in &snap.disk.health {
            hash.str(&health.device);
            hash.u32(health.used_percent.unwrap_or(0) as u32);
            hash.u64(health.media_errors.unwrap_or(0));
            hash.u32(health.available_spare.unwrap_or(0) as u32);
            hash.u32(health.critical_warning.unwrap_or(0) as u32);
            hash.u32(health.passed.map_or(2, u32::from));
        }
        hash.u32(self.disk_selected as u32);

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
        hash.u32(u32::from(self.cpu_freq));
        hash.u32(self.process_sort as u32);
        hash.u32(u32::from(self.process_desc));
        hash.str(&self.process_query);
        hash.u32(self.search_cursor as u32);
        hash.u32(self.process_cursor as u32);
        hash.u32(self.process_marks.len() as u32);
        for pid in &self.process_marks {
            hash.u32(*pid);
        }
        hash.u32(u32::from(self.search_open));
        hash.u32(quantize_unit(self.animator.search()));
        hash.u32(u32::from(self.monitor_open()));
        hash.u32(self.monitor_pid.unwrap_or(0));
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

/// Used fraction of mount `index`, or zero when there is no such mount.
fn disk_usage(mounts: &[crate::metrics::DiskStorage], index: usize) -> f32 {
    mounts.get(index).map_or(0.0, |mount| {
        if mount.total == 0 {
            0.0
        } else {
            (mount.used as f32 / mount.total as f32).clamp(0.0, 1.0)
        }
    })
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
                model: String::new(),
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
                    threads: 2 + i,
                    activity: [0; 5],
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
    fn number_keys_toggle_the_new_panel_order() {
        let (mut app, _) = make_app();
        // CPU, Process and RAM start visible; the rest start hidden.
        for (key, panel) in [
            ('1', Panel::Cpu),
            ('2', Panel::Process),
            ('3', Panel::Ram),
            ('4', Panel::Net),
            ('5', Panel::Disk),
            ('6', Panel::Gpu),
        ] {
            let was_shown = app.panels().is_shown(panel);
            // First press flips visibility.
            app.handle_key(KeyCode::Char(key));
            assert_eq!(
                app.panels().is_shown(panel),
                !was_shown,
                "key {key} toggles {panel:?}"
            );
            // Second press flips back, keeping detail mode.
            app.handle_key(KeyCode::Char(key));
            assert_eq!(app.panels().is_shown(panel), was_shown, "key {key}");
            if was_shown {
                let expected = if panel == Panel::Cpu {
                    Mode::Graph
                } else {
                    Mode::Detail
                };
                assert_eq!(app.panel_mode(panel), Some(expected), "key {key}");
            }
        }
        // Old digits no longer open panels.
        app.handle_key(KeyCode::Char('0'));
        app.handle_key(KeyCode::Char('7'));
        assert_eq!(app.panel_mode(Panel::Net), None);
    }

    #[test]
    fn animating_flag_covers_running_timelines() {
        let (mut app, _) = make_app();
        assert!(!app.is_animating(), "startup settles its fades");
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert!(app.is_animating(), "focus change starts a timeline");
        // Stay below the 500 ms sample interval so bar easing does not restart.
        for _ in 0..20 {
            app.tick(Duration::from_millis(16));
        }
        assert!(!app.is_animating(), "focus transition finished");
    }

    #[test]
    fn monitor_follows_the_process_cursor_and_closes_on_esc() {
        let (mut app, _) = make_app();
        assert_eq!(app.focused_panel(), Panel::Process);
        app.handle_key(KeyCode::Enter);
        assert!(app.monitor_open());
        assert_eq!(
            app.monitor_processes().first().map(|process| process.pid),
            Some(102)
        );

        // Moving the cursor retargets the monitor and resets its history.
        app.handle_key(KeyCode::Down);
        assert_eq!(
            app.monitor_processes().first().map(|process| process.pid),
            Some(101)
        );
        assert_eq!(
            app.history().process_tracks[0].cpu.len(),
            1,
            "reset then reseeded"
        );

        // Esc closes the monitor first, not the menu.
        app.handle_key(KeyCode::Esc);
        assert!(!app.monitor_open());
        assert!(!app.menu_open());

        // Enter toggles it shut too.
        app.handle_key(KeyCode::Enter);
        assert!(app.monitor_open());
        app.handle_key(KeyCode::Enter);
        assert!(!app.monitor_open());
    }

    #[test]
    fn hiding_the_process_panel_closes_the_monitor() {
        let (mut app, _) = make_app();
        app.handle_key(KeyCode::Enter);
        assert!(app.monitor_open());
        app.handle_key(KeyCode::Char('2'));
        assert!(!app.panels().is_shown(Panel::Process));
        assert!(!app.monitor_open());
    }

    #[test]
    fn opening_a_panel_focuses_it() {
        let (mut app, _) = make_app();
        app.handle_key(KeyCode::Char('5'));
        assert!(app.panels().is_shown(Panel::Disk));
        assert_eq!(app.focused_panel(), Panel::Disk, "opened panel is focused");
        for _ in 0..30 {
            app.tick(Duration::from_millis(16));
        }
        assert!(
            (app.focus_progress(Panel::Disk) - 1.0).abs() < 1e-3,
            "focus progress = {}",
            app.focus_progress(Panel::Disk)
        );
        assert!(
            (app.panel_alpha(Panel::Disk) - 1.0).abs() < 1e-3,
            "panel alpha = {}",
            app.panel_alpha(Panel::Disk)
        );
        app.handle_key(KeyCode::Char('5'));
        assert!(!app.panels().is_shown(Panel::Disk));
        assert_ne!(app.focused_panel(), Panel::Disk, "hidden panel loses focus");
    }

    #[test]
    fn closing_a_panel_frees_its_space() {
        let (mut app, _) = make_app();
        let before = app.panel_rect(Panel::Ram);
        app.handle_key(KeyCode::Char('3'));
        settle(&mut app);
        assert!(before.height > 0);
        assert_eq!(app.panel_rect(Panel::Ram).height, 0);
        // CPU takes the whole module row once RAM is gone.
        assert!(app.panel_rect(Panel::Cpu).width > before.width);
    }

    #[test]
    fn frame_rate_defaults_to_sixty_and_steps_through_the_table() {
        assert_eq!(Config::default().frame_rate, 60);
        let (mut app, _) = make_app();
        assert_eq!(app.frame_rate(), 60);
        app.handle_key(KeyCode::Char('m'));
        app.handle_key(KeyCode::Up); // FPS row
        app.handle_key(KeyCode::Right);
        assert_eq!(app.frame_rate(), 90);
        app.handle_key(KeyCode::Left);
        assert_eq!(app.frame_rate(), 60);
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
        // Wraps around to the FPS entry, which Enter and the arrows adjust.
        app.handle_key(KeyCode::Up);
        assert_eq!(app.menu_index(), layout::FPS_MENU);
        let fps = app.frame_rate();
        app.handle_key(KeyCode::Enter);
        assert!(app.frame_rate() > fps, "Enter steps the frame rate up");
        app.handle_key(KeyCode::Left);
        assert_eq!(app.frame_rate(), fps, "left steps it back down");

        // One row up is the refresh interval.
        app.handle_key(KeyCode::Up);
        assert_eq!(app.menu_index(), layout::REFRESH_MENU);
        let interval = app.interval();
        app.handle_key(KeyCode::Right);
        assert!(app.interval() < interval, "right refreshes faster");
        app.handle_key(KeyCode::Left);
        assert_eq!(app.interval(), interval);

        // One row up is the graph style.
        app.handle_key(KeyCode::Up);
        assert_eq!(app.menu_index(), layout::GRAPH_STYLE_MENU);
        let style = app.graph_style();
        app.handle_key(KeyCode::Enter);
        assert_ne!(
            app.graph_style(),
            style,
            "style entry should cycle on Enter"
        );

        // A panel entry still toggles with Enter: row 0 is CPU.
        for _ in 0..3 {
            app.handle_key(KeyCode::Down);
        }
        assert_eq!(app.menu_index(), 0);
        app.handle_key(KeyCode::Enter);
        assert!(!app.panels().is_shown(Panel::Cpu));
        app.handle_key(KeyCode::Enter);
        assert!(app.panels().is_shown(Panel::Cpu));

        // CPU is graph-only: left/right keep it in graph mode.
        app.handle_key(KeyCode::Right);
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));
        app.handle_key(KeyCode::Left);
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));

        // Esc closes the menu.
        app.handle_key(KeyCode::Esc);
        assert!(!app.menu_open());
    }

    #[test]
    fn graph_style_key_cycles_from_anywhere() {
        let (mut app, _) = make_app();
        let style = app.graph_style();
        app.handle_key(KeyCode::Char('G'));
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
        app.handle_key(KeyCode::Char('G'));
        assert_eq!(app.graph_style().name(), "eighths");
        for _ in 0..3 {
            app.handle_key(KeyCode::Char('G'));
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

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.handle_key_event(key(KeyCode::Char(ch), KeyModifiers::NONE));
        }
    }

    #[test]
    fn process_sort_letters_select_and_flip_the_column() {
        let (mut app, _) = make_app();
        assert_eq!(app.process_sort(), (ProcessSort::Cpu, true));
        let hottest: Vec<u32> = app.visible_processes().iter().map(|p| p.pid).collect();
        assert_eq!(hottest, vec![102, 101, 100]);

        app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.process_sort(), (ProcessSort::Cpu, false));
        let coldest: Vec<u32> = app.visible_processes().iter().map(|p| p.pid).collect();
        assert_eq!(coldest, vec![100, 101, 102]);

        app.handle_key_event(key(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_eq!(app.process_sort(), (ProcessSort::Pid, false));
        app.handle_key_event(key(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_eq!(app.process_sort(), (ProcessSort::Pid, true));
    }

    #[test]
    fn changing_focus_away_from_process_closes_the_search() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        type_text(&mut app, "proc");
        assert!(app.search_open());
        app.set_focus(Panel::Cpu);
        assert!(!app.search_open());
        assert!(app.search_query().is_empty(), "leaving clears the filter");
    }

    #[test]
    fn search_cursor_moves_and_edits_at_its_position() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        type_text(&mut app, "abc");
        assert_eq!(app.search_query(), "abc");
        assert_eq!(app.search_cursor(), 3);

        let before = app.frame_signature();
        app.handle_key_event(key(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.search_cursor(), 2);
        assert_ne!(before, app.frame_signature(), "cursor move redraws");

        type_text(&mut app, "x");
        assert_eq!(app.search_query(), "abxc");
        assert_eq!(app.search_cursor(), 3);

        app.handle_key_event(key(KeyCode::Backspace, KeyModifiers::NONE));
        assert_eq!(app.search_query(), "abc");
        assert_eq!(app.search_cursor(), 2);

        app.handle_key_event(key(KeyCode::Home, KeyModifiers::NONE));
        type_text(&mut app, "z");
        assert_eq!(app.search_query(), "zabc");
        assert_eq!(app.search_cursor(), 1);

        app.handle_key_event(key(KeyCode::End, KeyModifiers::NONE));
        app.handle_key_event(key(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(app.search_query(), "zabc");
        app.handle_key_event(key(KeyCode::Home, KeyModifiers::NONE));
        app.handle_key_event(key(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(app.search_query(), "abc");
        assert_eq!(app.search_cursor(), 0);
    }

    #[test]
    fn esc_reverses_the_search_reveal() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        for _ in 0..20 {
            app.tick(Duration::from_millis(16));
        }
        let peak = app.search_progress();
        assert!(peak > 0.1, "search is opening: {peak}");
        app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.search_open());
        for _ in 0..10 {
            app.tick(Duration::from_millis(16));
        }
        assert!(app.search_progress() < peak, "closing reverses the wipe");
    }

    #[test]
    fn m_closes_help_before_opening_the_menu() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('h'), KeyModifiers::NONE));
        assert!(app.show_help());
        app.handle_key_event(key(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(!app.show_help());
        assert!(!app.menu_open(), "m mirrors Esc while help is open");
    }

    #[test]
    fn mouse_wheel_scrolls_the_process_cursor() {
        let (mut app, _) = make_app();
        assert_eq!(app.focused_panel(), Panel::Process);
        let rect = app.panel_rect(Panel::Process);
        let x = rect.x + 2;
        let y = rect.y + 2;
        app.handle_mouse(mouse(MouseEventKind::ScrollDown, x, y));
        assert_eq!(app.process_cursor(), 2, "wheel scrolls by three, clamped");
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, x, y));
        assert_eq!(app.process_cursor(), 0);
    }

    #[test]
    fn uppercase_m_never_opens_the_menu() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('M'), KeyModifiers::SHIFT));
        assert!(!app.menu_open(), "Shift+M acts as Esc, not the menu key");
    }

    #[test]
    fn shift_m_closes_overlays_first_then_sorts_memory() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(app.menu_open());
        app.handle_key_event(key(KeyCode::Char('M'), KeyModifiers::SHIFT));
        assert!(!app.menu_open(), "Shift+M mirrors Esc");

        app.handle_key_event(key(KeyCode::Char('M'), KeyModifiers::SHIFT));
        assert_eq!(app.process_sort(), (ProcessSort::Mem, true));
        let heaviest: Vec<u32> = app.visible_processes().iter().map(|p| p.pid).collect();
        assert_eq!(heaviest, vec![102, 101, 100]);
    }

    #[test]
    fn f_filters_by_name_and_esc_clears_it() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        assert!(app.search_open());

        type_text(&mut app, "proc1");
        assert_eq!(app.search_query(), "proc1");
        let visible: Vec<u32> = app.visible_processes().iter().map(|p| p.pid).collect();
        assert_eq!(visible, vec![101]);

        app.handle_key_event(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.search_open());
        assert_eq!(app.search_query(), "proc1", "Enter commits the filter");
        assert_eq!(app.visible_processes().len(), 1);

        // Reopen with the query intact, then cancel with Esc.
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        assert_eq!(app.search_query(), "proc1");
        app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.search_open());
        assert_eq!(app.search_query(), "", "Esc clears the filter");
        assert_eq!(app.visible_processes().len(), 3);

        // Enter closes the field but keeps the filter, so the table can
        // still be navigated among the results.
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        type_text(&mut app, "proc1");
        app.handle_key_event(key(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.search_open());
        assert_eq!(app.search_query(), "proc1", "Enter keeps the filter");
        assert_eq!(app.visible_processes().len(), 1);
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.process_cursor(), 0);
    }

    #[test]
    fn search_matches_a_numeric_pid() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        type_text(&mut app, "101");
        let visible: Vec<u32> = app.visible_processes().iter().map(|p| p.pid).collect();
        assert_eq!(visible, vec![101]);
    }

    #[test]
    fn cursor_moves_and_marks_survive_sorting_and_filtering() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.process_cursor(), 1);
        app.handle_key_event(key(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(app.process_marks().contains(&101));

        app.handle_key_event(key(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_eq!(app.process_sort(), (ProcessSort::Pid, false));
        assert!(app.process_marks().contains(&101));

        app.handle_key_event(key(KeyCode::Char('f'), KeyModifiers::NONE));
        type_text(&mut app, "proc2");
        assert_eq!(
            app.process_cursor(),
            0,
            "cursor clamps to the filtered rows"
        );
        assert!(app.process_marks().contains(&101));
    }

    #[test]
    fn process_view_state_changes_the_frame_signature() {
        let (mut app, _) = make_app();
        let first = app.frame_signature();
        app.handle_key_event(key(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_ne!(first, app.frame_signature(), "sort order redraws");
        let sorted = app.frame_signature();
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::NONE));
        assert_ne!(sorted, app.frame_signature(), "cursor redraws");
        let cursor = app.frame_signature();
        app.handle_key_event(key(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_ne!(cursor, app.frame_signature(), "marks redraw");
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
    fn long_idle_frames_do_not_fast_forward_animations() {
        let (mut app, _) = make_app();
        settle(&mut app);
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        // The loop can sleep for a whole interval before the key arrives, so
        // the next tick carries a huge dt. It must advance one short step.
        app.tick(Duration::from_secs(2));
        let progress = app.focus_progress(Panel::Cpu);
        assert!(progress > 0.0 && progress < 1.0, "progress = {progress}");
    }

    #[test]
    fn f_swaps_the_cpu_graph_upper_half_and_changes_the_frame() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));
        assert!(!app.cpu_freq_view());
        let before = app.frame_signature();
        app.handle_key(KeyCode::Char('f'));
        assert!(app.cpu_freq_view());
        assert_ne!(
            app.frame_signature(),
            before,
            "signature must invalidate cache"
        );
    }

    #[test]
    fn first_letter_runs_the_focused_action() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        // CPU is graph-only and its button is [f]req.
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));
        assert_eq!(app.action_labels(Panel::Cpu), &["freq"]);
        app.handle_key(KeyCode::Char('f'));
        assert!(app.cpu_freq_view());
        app.handle_key(KeyCode::Char('f'));
        assert!(!app.cpu_freq_view());

        // RAM still has [g]raph / [d]etail actions.
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Ram);
        assert_eq!(app.panel_mode(Panel::Ram), Some(Mode::Detail));
        app.handle_key(KeyCode::Char('g'));
        assert_eq!(app.panel_mode(Panel::Ram), Some(Mode::Graph));
        app.handle_key(KeyCode::Char('d'));
        assert_eq!(app.panel_mode(Panel::Ram), Some(Mode::Detail));

        // Uppercase G still cycles the graph style.
        let style = app.graph_style();
        app.handle_key(KeyCode::Char('G'));
        assert_ne!(app.graph_style(), style);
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
        settle(&mut app);
        assert_eq!(app.focused_panel(), Panel::Cpu);
        let before = app.panel_rect(Panel::Cpu);

        // Left edge is pinned to the terminal: Shift+Left shrinks from the
        // shared right edge instead of doing nothing.
        app.handle_key_event(key(KeyCode::Left, KeyModifiers::SHIFT));
        settle(&mut app);
        let narrower = app.panel_rect(Panel::Cpu);
        assert_eq!(narrower.width, before.width - 1);
        assert_eq!(narrower.x, before.x);
        assert_eq!(app.panel_rect(Panel::Ram).x, narrower.right());

        // Growing back restores the original width.
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), before);

        // Same for height against the process table below.
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu).height, before.height - 1);
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), before);

        // Never shrinks below the minimum size.
        for _ in 0..40 {
            app.handle_key_event(key(KeyCode::Up, KeyModifiers::SHIFT));
            settle(&mut app);
        }
        assert_eq!(app.panel_rect(Panel::Cpu).height, layout::MIN_HEIGHT);
    }

    #[test]
    fn resizes_keep_every_panel_edge_to_edge() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        settle(&mut app);
        let cpu = app.panel_rect(Panel::Cpu);
        let ram = app.panel_rect(Panel::Ram);
        let process = app.panel_rect(Panel::Process);
        assert_eq!(ram.x, cpu.right(), "tiled panels should touch");

        app.handle_key_event(key(KeyCode::Right, KeyModifiers::SHIFT));
        settle(&mut app);
        let wider = app.panel_rect(Panel::Cpu);
        let squeezed = app.panel_rect(Panel::Ram);
        assert_eq!(wider.width, cpu.width + 1);
        assert_eq!(squeezed.width, ram.width - 1);
        assert_eq!(squeezed.x, wider.right(), "resize must not leave a gap");
        assert_eq!(app.panel_rect(Panel::Process), process);

        app.handle_key_event(key(KeyCode::Left, KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), cpu);
        assert_eq!(app.panel_rect(Panel::Ram), ram);
    }

    #[test]
    fn shift_alt_arrow_swaps_with_the_neighbour() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        settle(&mut app);
        let cpu = app.panel_rect(Panel::Cpu);
        let ram = app.panel_rect(Panel::Ram);
        let process = app.panel_rect(Panel::Process);

        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT | KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), ram);
        assert_eq!(app.panel_rect(Panel::Ram), cpu);
        assert_eq!(app.panel_rect(Panel::Process), process);

        // Swapping down exchanges CPU with the process table.
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::ALT | KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), process);
        assert_eq!(app.panel_rect(Panel::Process), ram);
    }

    #[test]
    fn shift_alt_arrows_swap_and_reset_restores_tiling() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        settle(&mut app);
        let before = app.panel_rect(Panel::Cpu);

        app.handle_key_event(key(KeyCode::Right, KeyModifiers::ALT | KeyModifiers::SHIFT));
        settle(&mut app);
        assert_ne!(app.panel_rect(Panel::Cpu), before);
        app.handle_key(KeyCode::Char('r'));
        settle(&mut app);
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), before);

        // No neighbour in that direction: nothing changes.
        app.handle_key_event(key(KeyCode::Left, KeyModifiers::ALT | KeyModifiers::SHIFT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), before);
    }

    #[test]
    fn x_closes_and_enter_runs_the_focused_action() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        let rect = app.panel_rect(Panel::Cpu);
        assert_eq!(app.panel_mode(Panel::Cpu), Some(Mode::Graph));

        // Enter runs the first action, which is [f]req on the CPU graph.
        app.handle_key(KeyCode::Enter);
        assert!(app.cpu_freq_view());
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

        // Clicking the CPU graph's action button toggles [f]req.
        let label = app.action_labels(Panel::Cpu)[0];
        let action = crate::ui::frame::action_rect(cpu, label).unwrap();
        click(&mut app, action.x + 1, action.y);
        assert!(app.cpu_freq_view());
        assert_eq!(app.panel_rect(Panel::Cpu), cpu);

        // Dragging RAM's shared left border right shrinks it while CPU grows.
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
        settle(&mut app);
        let shrunk = app.panel_rect(Panel::Ram);
        assert_eq!(shrunk.x, ram.x + 2);
        assert_eq!(shrunk.width, ram.width - 2);
        assert_eq!(app.panel_rect(Panel::Cpu).right(), shrunk.x);

        // Dragging RAM's interior onto CPU swaps the two panels on release.
        let ram = app.panel_rect(Panel::Ram);
        let cpu = app.panel_rect(Panel::Cpu);
        app.handle_mouse(mouse(
            MouseEventKind::Down(MouseButton::Left),
            ram.x + 3,
            ram.y + 2,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            cpu.x + 3,
            cpu.y + 2,
        ));
        app.handle_mouse(mouse(
            MouseEventKind::Up(MouseButton::Left),
            cpu.x + 3,
            cpu.y + 2,
        ));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Ram), cpu);
        assert_eq!(app.panel_rect(Panel::Cpu), ram);

        // Clicking [X] closes the panel.
        let rect = app.panel_rect(Panel::Cpu);
        let close = crate::ui::frame::close_rect(rect).unwrap();
        click(&mut app, close.x + 1, close.y);
        assert_eq!(app.panel_mode(Panel::Cpu), None);
    }

    #[test]
    fn poll_timeout_sleeps_until_the_next_sample_when_idle() {
        let config = Config {
            animations: false,
            interval: Duration::from_millis(500),
            ..config()
        };
        let mut app = app_with(vec![fake_snapshot()], config);
        let frame = Duration::from_millis(16);
        assert_eq!(
            app.poll_timeout(Duration::ZERO, frame),
            Duration::from_millis(500)
        );

        // A focus change starts the title animation: poll at frame rate.
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(
            app.poll_timeout(Duration::from_millis(4), frame),
            Duration::from_millis(12)
        );
        app.tick(Duration::from_millis(16));
        assert_eq!(
            app.poll_timeout(Duration::ZERO, frame),
            Duration::from_millis(484)
        );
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
        // Easing settles after at most 250 ms, then rests. Ticks are capped
        // to one animation step, so advance in frame-sized slices.
        for _ in 0..2 {
            app.tick(Duration::from_millis(50));
        }
        let mid = app.displayed().cpu_total;
        assert!(mid > 0.5 && mid < 0.9, "mid = {mid}");
        for _ in 0..3 {
            app.tick(Duration::from_millis(50));
        }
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
                interval: Duration::from_millis(100),
                ..Config::default()
            },
        );
        slow.tick(Duration::from_millis(1000));
        fast.tick(Duration::from_millis(100));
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
        let ram = app.panel_rect(Panel::Ram);
        let inner_width = ram.width - 2;
        let memory = &app.snapshot().memory;
        // Use the label width at the low values the pair search probes.
        let label_len = crate::ui::memory::entry_label_len("RAM", memory.used, memory.total, 0.0);
        let width = crate::ui::memory::entry_bar_width(inner_width, label_len);
        assert!(width > 0, "test panel should draw RAM bars");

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

        app.displayed.ram = a;
        let first = app.frame_signature();
        app.displayed.ram = b;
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
    fn layout_survives_a_terminal_resize() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        settle(&mut app);
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::SHIFT));
        settle(&mut app);
        app.handle_key_event(key(KeyCode::Down, KeyModifiers::SHIFT));
        settle(&mut app);
        let before = app.panel_rect(Panel::Cpu);
        app.resize(Rect::new(0, 0, 60, 20));
        settle(&mut app);
        let after = app.panel_rect(Panel::Cpu);
        assert!(after.height < before.height);
        assert!(after.width <= 60);
        assert!(after.y + after.height <= 20);
        // Ratios are relative, so the panels still fill the smaller body.
        let process = app.panel_rect(Panel::Process);
        let ram = app.panel_rect(Panel::Ram);
        assert_eq!(after.right(), ram.x);
        assert_eq!(after.bottom(), process.y);
        assert_eq!(process.bottom(), 20);
        assert_eq!(ram.right(), 60);
    }

    #[test]
    fn new_panel_splits_the_focused_panel_not_the_largest() {
        let (mut app, _) = make_app();
        // Focus CPU, close it, then show it again while Process is focused.
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        app.handle_key(KeyCode::Char('x'));
        settle(&mut app);
        assert_eq!(app.focused_panel(), Panel::Process);
        let process = app.panel_rect(Panel::Process);
        let ram = app.panel_rect(Panel::Ram);
        assert_eq!(ram.height, process.y, "RAM sits above Process");

        app.handle_key(KeyCode::Char('1'));
        settle(&mut app);
        let cpu = app.panel_rect(Panel::Cpu);
        // The CPU lands inside the old Process box, not beside RAM.
        assert!(cpu.y >= process.y, "cpu = {cpu:?}, process = {process:?}");
        assert_eq!(cpu.y, process.y);
        assert_eq!(cpu.bottom(), process.bottom());
        assert_eq!(cpu.right(), process.right());
        assert!(cpu.x > process.x, "cpu should share the bottom row");
        assert_eq!(app.panel_rect(Panel::Ram), ram);
    }

    #[test]
    fn alt_o_rotates_a_balanced_split() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        assert_eq!(app.focused_panel(), Panel::Cpu);
        let cpu = app.panel_rect(Panel::Cpu);
        let ram = app.panel_rect(Panel::Ram);
        assert_eq!(cpu.y, ram.y);

        app.handle_key_event(key(KeyCode::Char('o'), KeyModifiers::ALT));
        settle(&mut app);
        let rotated = app.panel_rect(Panel::Cpu);
        assert_eq!(rotated.x, app.panel_rect(Panel::Ram).x);
        assert_eq!(rotated.y, cpu.y);
        assert!(rotated.height < cpu.height);

        // A lopsided split is left alone.
        for _ in 0..4 {
            app.handle_key_event(key(KeyCode::Down, KeyModifiers::SHIFT));
        }
        settle(&mut app);
        let before = app.panel_rect(Panel::Cpu);
        app.handle_key_event(key(KeyCode::Char('o'), KeyModifiers::ALT));
        settle(&mut app);
        assert_eq!(app.panel_rect(Panel::Cpu), before);
    }

    #[test]
    fn session_round_trips_and_restores_the_layout() {
        let (mut app, _) = make_app();
        app.handle_key_event(key(KeyCode::Up, KeyModifiers::ALT));
        app.handle_key_event(key(KeyCode::Right, KeyModifiers::SHIFT));
        app.handle_key(KeyCode::Char('6')); // show GPU
        app.handle_key(KeyCode::Char('G')); // non-default graph style
        app.handle_key(KeyCode::Char('+')); // faster refresh interval
        settle(&mut app);

        let session = app.session();
        let text = session.encode();
        let decoded = crate::config::Session::decode(&text).expect("session decodes");
        assert_eq!(decoded.panels, session.panels);
        assert_eq!(decoded.focused, session.focused);
        assert_eq!(decoded.graph_style, session.graph_style);
        assert_eq!(decoded.interval_ms, session.interval_ms);
        assert_eq!(decoded.interval_ms, 250, "non-default refresh survives");
        assert_eq!(decoded.frame_rate, session.frame_rate);
        assert_eq!(
            decoded.tiling.rects(Rect::new(0, 0, 120, 40)),
            session.tiling.rects(Rect::new(0, 0, 120, 40))
        );

        let (mut restored, _) = make_app();
        restored.restore_session(decoded);
        restored.resize(AREA);
        settle(&mut restored);
        for panel in Panel::ALL {
            assert_eq!(restored.panel_rect(panel), app.panel_rect(panel));
        }
        assert_eq!(restored.focused_panel(), app.focused_panel());
        assert_eq!(restored.graph_style(), app.graph_style());
        assert_eq!(restored.interval(), app.interval());
        assert_eq!(restored.frame_rate(), app.frame_rate());
    }

    #[test]
    fn mismatched_or_corrupt_sessions_fall_back() {
        // A layout that does not match the panels is replaced by a default tree.
        let text = "layout = \"cols(500;cpu;ram)\"\npanels = \"cpu:detail\"\nfocus = \"ram\"\n";
        let session = crate::config::Session::decode(text).expect("still decodes");
        // CPU is graph-only, so a saved detail mode clamps to graph.
        assert_eq!(session.panels.entries(), vec![(Panel::Cpu, Mode::Graph)]);
        assert_eq!(session.focused, Panel::Cpu);
        assert_eq!(session.tiling, Tiling::default_for(&session.panels, false));

        assert_eq!(
            crate::config::Session::decode("panels = \"cpu:nope\""),
            None
        );
        assert_eq!(
            crate::config::Session::decode("layout = \"cols(500;cpu;ram)\""),
            None
        );
    }
}
