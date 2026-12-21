//! Application state: the latest metrics snapshot, panel composition and the
//! animation timelines.

use std::time::Duration;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::animator::Animator;
use crate::config::Config;
use crate::history::History;
use crate::layout::{self, Mode, PANEL_COUNT, Panel, PanelSet};
use crate::metrics::{Metrics, SystemSnapshot};
use crate::theme::Theme;

/// Sampling intervals cycled with `-` / `+`, in milliseconds.
pub const INTERVALS: [u64; 7] = [100, 200, 250, 500, 1000, 2000, 5000];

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
        animator.tick(Duration::from_secs(1));

        let mut visible = [false; PANEL_COUNT];
        for panel in Panel::ALL {
            visible[panel.index()] = panels.is_shown(panel);
        }

        let mut history = History::new();
        history.push(&snapshot);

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
            history,
            menu_open: false,
            menu_index: 0,
            theme_index,
            show_help: false,
            quit: false,
            since_sample: Duration::ZERO,
        }
    }

    /// Tells the app the terminal size; re-tiles the panels.
    pub fn resize(&mut self, area: Rect) {
        if self.area == area {
            return;
        }
        let first = self.area.width == 0 || self.area.height == 0;
        self.area = area;

        let target = layout::tile(layout::screen(area).body, &self.panels);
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

        self.since_sample += dt;
        if self.since_sample >= self.config.interval {
            self.snapshot = self.metrics.sample();
            self.history.push(&self.snapshot);
            self.since_sample = Duration::ZERO;
        }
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
        self.from = self.rects;
        self.to = layout::tile(layout::screen(self.area).body, &self.panels);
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

    /// Handles a full key event so Ctrl-C can be recognised (raw mode stops
    /// the terminal from turning it into a signal).
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        self.handle_key(key.code);
    }

    pub fn handle_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => self.quit = true,

            KeyCode::Char('m') | KeyCode::Char('M') => {
                self.menu_open = !self.menu_open;
                self.animator.toggle_menu(self.menu_open);
            }

            // Menu entries: `0` process, `1..=4` modules, `5..=8` graphs.
            KeyCode::Char(digit @ '0'..='8') => {
                self.apply_menu(digit as usize - '0' as usize);
            }

            // `+` refreshes faster (shorter interval), `-` slower.
            KeyCode::Char('+') | KeyCode::Char('=') => self.step_interval(true),
            KeyCode::Char('-') | KeyCode::Char('_') => self.step_interval(false),

            KeyCode::Char('h') | KeyCode::Char('H') | KeyCode::Char('?') | KeyCode::F(1) => {
                self.show_help = !self.show_help;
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

            _ => {}
        }
    }

    /// Toggles the panel behind menu entry `index`.
    fn apply_menu(&mut self, index: usize) {
        let Some((panel, mode)) = Panel::from_menu(index) else {
            return;
        };
        self.panels.toggle(panel, mode);
        self.retarget();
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
        }

        hash.u32(quantize(snap.net.rx_rate, 1.0));
        hash.u32(quantize(snap.net.tx_rate, 1.0));
        hash.u32(snap.net.interfaces.len() as u32);
        hash.u32(quantize_unit(snap.gpu.usage.unwrap_or(0.0)));
        hash.u32(u32::from(snap.gpu.available));
        hash.u64(snap.gpu.vram_used.unwrap_or(0));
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
        }
        hash.u32(quantize_unit(self.animator.layout()));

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
}

/// Converts a `0..=1` value to an 8-bit level.
fn quantize_unit(value: f32) -> u32 {
    (value.clamp(0.0, 1.0) * 255.0) as u32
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
        // Wraps around.
        app.handle_key(KeyCode::Up);
        assert_eq!(app.menu_index(), layout::MENU_ENTRIES - 1);

        // Enter toggles the selected entry (8 = RAM graph).
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.panel_mode(Panel::Ram), Some(Mode::Graph));

        // Esc closes the menu.
        app.handle_key(KeyCode::Esc);
        assert!(!app.menu_open());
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
}
