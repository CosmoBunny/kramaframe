//! kramaframe-driven UI animations: layout tweens, panel fades and overlays.
//!
//! The animator uses the heap-backed `KramaFrame` so it can live inside `App`
//! without a lifetime parameter. Per-frame reads are allocation-free.

use std::time::Duration;

use kramaframe::keylist::TRES16Bits;
use kramaframe::{BTclasslist, BTframelist, KramaFrame, btkramaframe};

use crate::layout::Panel;

type AnimFrame = KramaFrame<BTclasslist, BTframelist<TRES16Bits, i16>>;

/// Owns the animation timelines and advances them each frame.
pub struct Animator {
    krama: AnimFrame,
}

impl Animator {
    pub fn new() -> Self {
        Self {
            krama: btkramaframe!(<TRES16Bits, i16>
                "help" EaseOut [0] 0.18 s;
                "menu" EaseOut [0] 0.16 s;
                "search" Linear [0] 0.5 s;
                "layout" EaseInOut [0] 0.22 s;
                "bars" EaseOut [0] 1.0 s;
                "panel" EaseOut [0, 1, 2, 3, 4, 5, 6] 0.18 s;
                "focus" EaseOut [0, 1, 2, 3, 4, 5, 6] 0.18 s;
            ),
        }
    }

    /// Advances every running animation by `dt`.
    pub fn tick(&mut self, dt: Duration) {
        // Idle frames stay free: only touch the timelines when something runs.
        if !self.krama.is_any_animation_inprogress() {
            return;
        }

        let millis = if dt.is_zero() {
            0
        } else {
            // At least 1 ms for any positive delta, saturating at the u16 range.
            dt.as_millis().clamp(1, u16::MAX as u128) as u16
        };

        self.krama.update_progress(TRES16Bits::from_millis(millis));
    }

    /// Eased progress of one timeline, in `0..=1`.
    fn value(&self, class: &'static str, id: u32) -> f32 {
        self.krama
            .get_value_byrange_inclusive(class, id, 0.0f32..=1.0)
            .clamp(0.0, 1.0)
    }

    /// Drives one timeline toward `target` (1 when open): starts it, turns a
    /// mid-flight animation around, or lets it continue.
    fn animate_to(&mut self, class: &'static str, id: u32, open: bool) {
        let reversed = self.krama.is_reversed(class, id);
        let animating = self.krama.is_animating(class, id);
        let progress = self.krama.get_progress_f32(class, id);
        let at_end = progress >= 1.0;
        let at_start = progress <= 0.0;
        // Already where the caller wants to be: do not replay (a replay would
        // flash the overlay or focus bar after a long idle period).
        if !animating && ((open && !reversed && at_end) || (!open && at_start)) {
            return;
        }
        // A timeline restarted this frame sits on the `MIN` start signal: its
        // value is 0 but it is animating, and reversing `MIN` would overflow.
        let at_start_signal = progress == 0.0 && animating && !reversed;

        if open {
            if reversed {
                // Closing: turn around and continue opening from here.
                self.krama.reverse_animate(class, id);
            } else if !animating {
                // At rest (hidden or fully open): (re)play the opening.
                self.krama.restart_progress(class, id);
            }
            // Already opening: let it continue.
        } else if !reversed {
            if at_end || at_start_signal {
                // Fully open, or opened this very frame: close from the end.
                self.krama.reverse_start(class, id);
            } else if animating {
                // Opening: turn around mid-flight instead of snapping.
                self.krama.reverse_animate(class, id);
            }
        }
        // Already closing: let it continue.
    }

    /// Starts (or reverses) the help panel animation toward `open`.
    pub fn toggle_help(&mut self, open: bool) {
        self.animate_to("help", 0, open);
    }

    /// Help panel progress: 0 = hidden, 1 = fully open.
    pub fn help(&self) -> f32 {
        self.value("help", 0)
    }

    /// Starts (or reverses) the menu overlay animation toward `open`.
    pub fn toggle_menu(&mut self, open: bool) {
        self.animate_to("menu", 0, open);
    }

    /// Menu overlay progress: 0 = hidden, 1 = fully open.
    pub fn menu(&self) -> f32 {
        self.value("menu", 0)
    }

    /// Starts (or reverses) the process search reveal toward `open`.
    pub fn toggle_search(&mut self, open: bool) {
        self.animate_to("search", 0, open);
    }

    /// Search overlay progress: 0 = fully hidden, 1 = revealed and text faded in.
    pub fn search(&self) -> f32 {
        self.value("search", 0)
    }

    /// Restarts the layout tween; callers capture the current rects as the new
    /// start so retargeting mid-flight never snaps.
    pub fn retarget_layout(&mut self) {
        self.krama.restart_progress("layout", 0);
    }

    /// Eased layout tween progress: 0 = captured start, 1 = target.
    pub fn layout(&self) -> f32 {
        self.value("layout", 0)
    }

    /// Sets the bar transition duration to `interval` and plays it from the
    /// start. Tying the duration to the refresh interval keeps the bars
    /// gliding continuously between samples.
    pub fn restart_bars(&mut self, interval: Duration) {
        self.retime_bars(interval);
        self.krama.restart_progress("bars", 0);
    }

    /// Retunes the bar transition to a new refresh interval. A transition
    /// already in flight keeps its progress and finishes over the new time.
    pub fn retime_bars(&mut self, interval: Duration) {
        let millis = interval.as_millis().clamp(1, u16::MAX as u128) as u16;
        self.krama
            .set_timing("bars", 0, TRES16Bits::from_millis(millis));
    }

    /// Bar transition progress: 0 = previous values, 1 = latest sample.
    pub fn bars(&self) -> f32 {
        self.value("bars", 0)
    }

    /// Starts (or reverses) a panel's content fade toward `open`.
    pub fn toggle_panel(&mut self, panel: Panel, open: bool) {
        self.animate_to("panel", panel.index() as u32, open);
    }

    /// Panel fade: 0 = invisible, 1 = fully painted.
    pub fn panel(&self, panel: Panel) -> f32 {
        self.value("panel", panel.index() as u32)
    }

    /// Starts or reverses a panel's title focus bar.
    pub fn toggle_focus(&mut self, panel: Panel, focused: bool) {
        self.animate_to("focus", panel.index() as u32, focused);
    }

    /// Focus bar progress: 0 = unfocused, 1 = fully focused.
    pub fn focus(&self, panel: Panel) -> f32 {
        self.value("focus", panel.index() as u32)
    }

    /// Whether any animation is still running.
    pub fn is_running(&self) -> bool {
        self.krama.is_any_animation_inprogress()
    }

    /// Whether a transition that needs full frame rate is running. Slow bar
    /// easing is the only animation that looks fine at a lower rate, so the
    /// loop can skip redundant redraws while only bars move.
    pub fn needs_full_rate(&self) -> bool {
        ["help", "menu", "search", "layout"]
            .iter()
            .any(|class| self.krama.is_animating(class, 0))
            || (0..crate::layout::PANEL_COUNT as u32).any(|id| {
                self.krama.is_animating("panel", id) || self.krama.is_animating("focus", id)
            })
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
        assert_eq!(anim.search(), 0.0);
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
    fn redundant_toggles_do_not_replay() {
        let mut anim = Animator::new();
        anim.toggle_help(true);
        run(&mut anim, 20);
        assert!(!anim.is_running());
        anim.toggle_help(true);
        assert!(!anim.is_running(), "already open: nothing to restart");
        assert!((anim.help() - 1.0).abs() < 1e-3);

        anim.toggle_help(false);
        run(&mut anim, 20);
        anim.toggle_help(false);
        assert!(!anim.is_running(), "already closed: nothing to restart");
        assert!(anim.help() < 1e-3);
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
    fn focus_bar_covers_the_disk_panel() {
        let mut anim = Animator::new();
        anim.toggle_focus(Panel::Disk, true);
        run(&mut anim, 20);
        assert!((anim.focus(Panel::Disk) - 1.0).abs() < 1e-3);
        anim.toggle_focus(Panel::Disk, false);
        run(&mut anim, 20);
        assert!(anim.focus(Panel::Disk) < 1e-3);

        // The panel fade timeline must know about every panel too.
        anim.toggle_panel(Panel::Disk, true);
        run(&mut anim, 20);
        assert!((anim.panel(Panel::Disk) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn bar_easing_does_not_need_full_rate() {
        let mut anim = Animator::new();
        anim.restart_bars(Duration::from_millis(1000));
        assert!(anim.is_running());
        assert!(!anim.needs_full_rate(), "bars alone can redraw slower");
        anim.toggle_focus(Panel::Cpu, true);
        assert!(anim.needs_full_rate(), "focus needs full rate");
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
}
