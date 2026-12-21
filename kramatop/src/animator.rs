//! Formula-driven UI animations: layout tweens, panel fades and overlays.
//!
//! Each animated value is a small timeline: a progress in `0..=1`, a target
//! and a duration. Ticking adds `dt / duration` (or subtracts it when closing)
//! and the displayed value is an easing formula of the progress. That is a few
//! floating-point operations per value per frame, with no heap state, so the
//! cost stays flat no matter how many timelines are at rest.

use std::time::Duration;

use crate::layout::Panel;

/// Number of panels that can fade or hold a focus bar.
const PANELS: usize = crate::layout::PANEL_COUNT;
/// Duration of the overlay and panel transitions.
const QUICK: f32 = 0.18;
/// Duration of the layout tween.
const LAYOUT: f32 = 0.22;

/// Which easing curve a timeline displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Easing {
    /// Fast start, gentle finish.
    Out,
    /// Gentle at both ends.
    InOut,
}

/// One animated scalar.
#[derive(Clone, Copy, Debug)]
struct Timeline {
    /// Eased input, `0..=1`.
    progress: f32,
    /// Where `progress` is heading: `0` closed, `1` open.
    target: f32,
    /// Seconds a full `0 -> 1` traversal takes.
    duration: f32,
    easing: Easing,
}

impl Timeline {
    fn new(duration: f32, easing: Easing) -> Self {
        Self {
            progress: 0.0,
            target: 0.0,
            duration: duration.max(0.001),
            easing,
        }
    }

    /// Starts or reverses the animation toward `open`.
    fn set(&mut self, open: bool) {
        self.target = if open { 1.0 } else { 0.0 };
    }

    /// Jumps back to the start and plays toward fully open.
    fn restart(&mut self) {
        self.progress = 0.0;
        self.target = 1.0;
    }

    /// Advances by `dt` seconds, never past the target.
    fn tick(&mut self, dt: f32) {
        if self.progress == self.target {
            return;
        }
        let step = dt / self.duration;
        if self.progress < self.target {
            self.progress = (self.progress + step).min(self.target);
        } else {
            self.progress = (self.progress - step).max(self.target);
        }
    }

    fn is_running(&self) -> bool {
        self.progress != self.target
    }

    /// Eased display value of the current progress.
    fn value(&self) -> f32 {
        let p = self.progress.clamp(0.0, 1.0);
        match self.easing {
            // 1 - (1 - p)^3
            Easing::Out => {
                let rest = 1.0 - p;
                1.0 - rest * rest * rest
            }
            Easing::InOut => {
                if p < 0.5 {
                    4.0 * p * p * p
                } else {
                    let rest = -2.0 * p + 2.0;
                    1.0 - rest * rest * rest / 2.0
                }
            }
        }
    }
}

/// Owns the animation timelines and advances them each frame.
pub struct Animator {
    help: Timeline,
    menu: Timeline,
    layout: Timeline,
    bars: Timeline,
    panel: [Timeline; PANELS],
    focus: [Timeline; PANELS],
}

impl Animator {
    pub fn new() -> Self {
        Self {
            help: Timeline::new(QUICK, Easing::Out),
            menu: Timeline::new(QUICK, Easing::Out),
            layout: Timeline::new(LAYOUT, Easing::InOut),
            bars: Timeline::new(1.0, Easing::Out),
            panel: std::array::from_fn(|_| Timeline::new(QUICK, Easing::Out)),
            focus: std::array::from_fn(|_| Timeline::new(QUICK, Easing::Out)),
        }
    }

    /// Advances every running animation by `dt`.
    pub fn tick(&mut self, dt: Duration) {
        // Idle frames stay free: nothing below runs when everything is at rest.
        if !self.is_running() {
            return;
        }
        let dt = dt.as_secs_f32();
        if dt <= 0.0 {
            return;
        }
        self.help.tick(dt);
        self.menu.tick(dt);
        self.layout.tick(dt);
        self.bars.tick(dt);
        for timeline in &mut self.panel {
            timeline.tick(dt);
        }
        for timeline in &mut self.focus {
            timeline.tick(dt);
        }
    }

    /// Starts (or reverses) the help panel animation toward `open`.
    pub fn toggle_help(&mut self, open: bool) {
        self.help.set(open);
    }

    /// Help panel progress: 0 = hidden, 1 = fully open.
    pub fn help(&self) -> f32 {
        self.help.value()
    }

    /// Starts (or reverses) the menu overlay animation toward `open`.
    pub fn toggle_menu(&mut self, open: bool) {
        self.menu.set(open);
    }

    /// Menu overlay progress: 0 = hidden, 1 = fully open.
    pub fn menu(&self) -> f32 {
        self.menu.value()
    }

    /// Restarts the layout tween; callers capture the current rects as the new
    /// start so retargeting mid-flight never snaps.
    pub fn retarget_layout(&mut self) {
        self.layout.restart();
    }

    /// Eased layout tween progress: 0 = captured start, 1 = target.
    pub fn layout(&self) -> f32 {
        self.layout.value()
    }

    /// Sets the bar transition duration to `interval` and plays it from the
    /// start. Tying the duration to the refresh interval keeps the bars
    /// gliding continuously between samples.
    pub fn restart_bars(&mut self, interval: Duration) {
        self.retime_bars(interval);
        self.bars.restart();
    }

    /// Retunes the bar transition to a new refresh interval. A transition
    /// already in flight keeps its progress and finishes over the new time.
    pub fn retime_bars(&mut self, interval: Duration) {
        self.bars.duration = interval.as_secs_f32().max(0.001);
    }

    /// Bar transition progress: 0 = previous values, 1 = latest sample.
    pub fn bars(&self) -> f32 {
        self.bars.value()
    }

    /// Starts (or reverses) a panel's content fade toward `open`.
    pub fn toggle_panel(&mut self, panel: Panel, open: bool) {
        self.panel[panel.index()].set(open);
    }

    /// Panel fade: 0 = invisible, 1 = fully painted.
    pub fn panel(&self, panel: Panel) -> f32 {
        self.panel[panel.index()].value()
    }

    /// Starts or reverses a panel's title focus bar.
    pub fn toggle_focus(&mut self, panel: Panel, focused: bool) {
        self.focus[panel.index()].set(focused);
    }

    /// Focus bar progress: 0 = unfocused, 1 = fully focused.
    pub fn focus(&self, panel: Panel) -> f32 {
        self.focus[panel.index()].value()
    }

    /// Whether any animation is still running.
    pub fn is_running(&self) -> bool {
        self.help.is_running()
            || self.menu.is_running()
            || self.layout.is_running()
            || self.bars.is_running()
            || self.panel.iter().any(Timeline::is_running)
            || self.focus.iter().any(Timeline::is_running)
    }
}

impl Default for Animator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    /// Drive the animator for a number of fixed frames (no sleeping).
    fn run(anim: &mut Animator, frames: usize) {
        for _ in 0..frames {
            anim.tick(FRAME);
        }
    }

    #[test]
    fn starts_idle_and_hidden() {
        let anim = Animator::new();
        assert_eq!(anim.help(), 0.0);
        assert_eq!(anim.menu(), 0.0);
        assert_eq!(anim.layout(), 0.0);
        assert_eq!(anim.panel(Panel::Cpu), 0.0);
        assert!(!anim.is_running());
    }

    #[test]
    fn idle_tick_is_a_noop() {
        let mut anim = Animator::new();
        run(&mut anim, 10);
        assert_eq!(anim.help(), 0.0);
        assert!(!anim.is_running());
    }

    #[test]
    fn help_opens_and_finishes() {
        let mut anim = Animator::new();
        anim.toggle_help(true);
        assert!(anim.is_running());
        run(&mut anim, 20);
        assert!((anim.help() - 1.0).abs() < 1e-3, "help = {}", anim.help());
        assert!(!anim.is_running());
    }

    #[test]
    fn help_reverses_back_to_hidden() {
        let mut anim = Animator::new();
        anim.toggle_help(true);
        run(&mut anim, 20);
        anim.toggle_help(false);
        run(&mut anim, 20);
        assert!(anim.help() < 1e-3, "help = {}", anim.help());
        assert!(!anim.is_running());
    }

    #[test]
    fn rapid_toggle_turns_around_without_snapping() {
        let mut anim = Animator::new();
        anim.toggle_help(true);
        run(&mut anim, 6);

        let before = anim.help();
        assert!(before > 0.0 && before < 1.0, "mid = {before}");

        anim.toggle_help(false);
        assert!(anim.help() <= 1.0);
        assert!(anim.is_running());

        run(&mut anim, 20);
        assert!(anim.help() < 1e-3, "help = {}", anim.help());
    }

    #[test]
    fn menu_and_panels_animate_independently() {
        let mut anim = Animator::new();
        anim.toggle_menu(true);
        anim.toggle_panel(Panel::Ram, true);
        run(&mut anim, 20);
        assert!((anim.menu() - 1.0).abs() < 1e-3);
        assert!((anim.panel(Panel::Ram) - 1.0).abs() < 1e-3);
        // A panel that was never opened stays hidden.
        assert_eq!(anim.panel(Panel::Gpu), 0.0);
    }

    #[test]
    fn bars_transition_tracks_the_refresh_interval() {
        let mut slow = Animator::new();
        slow.restart_bars(Duration::from_millis(1000));
        let mut fast = Animator::new();
        fast.restart_bars(Duration::from_millis(100));
        // One 50 ms frame gets halfway through a 100 ms transition but only
        // 5% of a 1000 ms one.
        slow.tick(Duration::from_millis(50));
        fast.tick(Duration::from_millis(50));
        assert!(slow.bars() < 0.15, "slow = {}", slow.bars());
        assert!(fast.bars() > 0.4, "fast = {}", fast.bars());
        assert!(slow.bars() < fast.bars());
    }

    #[test]
    fn retime_bars_changes_the_remaining_duration() {
        let mut anim = Animator::new();
        anim.restart_bars(Duration::from_millis(1000));
        anim.tick(Duration::from_millis(500));
        let before = anim.bars();
        anim.retime_bars(Duration::from_millis(2000));
        anim.tick(Duration::from_millis(100));
        // At half speed the new progress advances by roughly 0.05.
        assert!(anim.bars() > before && anim.bars() < before + 0.15);
    }

    #[test]
    fn focus_bar_fills_and_drains() {
        let mut anim = Animator::new();
        assert_eq!(anim.focus(Panel::Cpu), 0.0);
        anim.toggle_focus(Panel::Cpu, true);
        assert!(anim.is_running());
        run(&mut anim, 20);
        assert!((anim.focus(Panel::Cpu) - 1.0).abs() < 1e-3);
        anim.toggle_focus(Panel::Cpu, false);
        run(&mut anim, 5);
        let mid = anim.focus(Panel::Cpu);
        assert!(mid > 0.0 && mid < 1.0, "mid = {mid}");
        run(&mut anim, 20);
        assert!(anim.focus(Panel::Cpu) < 1e-3);
    }

    #[test]
    fn layout_retargets_from_the_start() {
        let mut anim = Animator::new();
        anim.retarget_layout();
        run(&mut anim, 5);
        let mid = anim.layout();
        assert!(mid > 0.0 && mid < 1.0);
        anim.retarget_layout();
        assert!(anim.layout() < mid);
        run(&mut anim, 20);
        assert!((anim.layout() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn timeline_never_overshoots_its_target() {
        let mut timeline = Timeline::new(0.1, Easing::Out);
        timeline.set(true);
        timeline.tick(10.0);
        assert_eq!(timeline.progress, 1.0);
        timeline.set(false);
        timeline.tick(10.0);
        assert_eq!(timeline.progress, 0.0);
        assert!(!timeline.is_running());
    }
}
