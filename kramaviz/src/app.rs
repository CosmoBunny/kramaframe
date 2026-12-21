//! Application state: bands, spring tuning, theme and event handling.

use crossterm::event::KeyCode;

use crate::config::NUM_BANDS;
use crate::physics::{Band, Integrator, SpringConfig};
use crate::theme::{Theme, THEMES};

/// Smallest auto-gain scale; keeps silence from being amplified into noise.
const MIN_SCALE: f32 = 0.05;
/// How fast the auto-gain releases per second when the signal drops.
const SCALE_RELEASE: f32 = 1.2;
/// Extra gain applied to the highest band, compensating for the natural
/// roll-off of high frequencies so they are not stuck at the floor.
const TILT: f32 = 2.0;
/// Number of low-frequency bands summed into the bass energy follower.
const BASS_BANDS: usize = 8;

pub struct App {
    left: [Band; NUM_BANDS],
    right: [Band; NUM_BANDS],

    /// 50/50 running average of the incoming levels per band.
    smooth_l: [f32; NUM_BANDS],
    smooth_r: [f32; NUM_BANDS],

    spring: SpringConfig,
    integrator: Integrator,
    theme_index: usize,

    /// Global auto-gain: only the loudest bar reaches the top, so the spectrum
    /// keeps its natural shape instead of flattening against the ceiling.
    scale: f32,
    /// Low-frequency energy follower that drives the center glow.
    bass_energy: f32,

    show_status: bool,
    quit: bool,
    device_name: String,
}

impl App {
    pub fn new(device_name: String) -> Self {
        Self {
            left: [Band::default(); NUM_BANDS],
            right: [Band::default(); NUM_BANDS],
            smooth_l: [0.0; NUM_BANDS],
            smooth_r: [0.0; NUM_BANDS],
            spring: SpringConfig::default(),
            integrator: Integrator::default(),
            theme_index: 0,
            scale: MIN_SCALE,
            bass_energy: 0.0,
            show_status: false,
            quit: false,
            device_name,
        }
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Advances smoothing, bass energy and every band's spring toward the new levels.
    pub fn tick(&mut self, levels_l: &[f32; NUM_BANDS], levels_r: &[f32; NUM_BANDS], dt: f32) {
        for i in 0..NUM_BANDS {
            // Spectral tilt: lift the high bands so they are not drowned by bass.
            // The FFT analyzer already smooths, so this is a direct target.
            let tilt = 1.0 + TILT * (i as f32 / (NUM_BANDS - 1) as f32);
            self.smooth_l[i] = levels_l[i] * tilt;
            self.smooth_r[i] = levels_r[i] * tilt;
        }

        {
            let Self {
                integrator,
                left,
                right,
                spring,
                smooth_l,
                smooth_r,
                ..
            } = self;

            integrator.advance(dt, |fixed_dt| {
                for i in 0..NUM_BANDS {
                    left[i].step(smooth_l[i], spring, fixed_dt);
                    right[i].step(smooth_r[i], spring, fixed_dt);
                }
            });
        }

        // Global auto-gain: jump to the loudest bar instantly, release slowly.
        // Only that bar reaches the top, so there is no flat saturated wall.
        let loudest = self
            .left
            .iter()
            .chain(self.right.iter())
            .map(|band| band.pos)
            .fold(0.0, f32::max);
        self.scale = (self.scale * (-SCALE_RELEASE * dt).exp())
            .max(loudest)
            .max(MIN_SCALE);

        // Bass energy drives the center glow. It is normalized by the auto-gain
        // so quiet bass still glows, and uses a fast attack / slow release so a
        // short bass hit blooms immediately and then fades out.
        let bass_peak = self
            .left
            .iter()
            .take(BASS_BANDS)
            .chain(self.right.iter().take(BASS_BANDS))
            .map(|band| band.pos)
            .fold(0.0, f32::max);
        let instant_bass = (bass_peak / self.scale.max(MIN_SCALE)).clamp(0.0, 1.0);
        let response = if instant_bass > self.bass_energy {
            0.6
        } else {
            0.05
        };
        self.bass_energy += (instant_bass - self.bass_energy) * response;
    }

    /// Handles a key press: arrows tune the spring, `t` cycles theme, `s` toggles status, `q` quits.
    pub fn handle_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => {
                self.spring.stiffness = (self.spring.stiffness + 20.0).clamp(20.0, 800.0);
            }
            KeyCode::Down => {
                self.spring.stiffness = (self.spring.stiffness - 20.0).clamp(20.0, 800.0);
            }
            KeyCode::Right => {
                self.spring.damping = (self.spring.damping + 1.0).clamp(1.0, 60.0);
            }
            KeyCode::Left => {
                self.spring.damping = (self.spring.damping - 1.0).clamp(1.0, 60.0);
            }
            KeyCode::Char('t') | KeyCode::Char('T') => {
                self.theme_index = (self.theme_index + 1) % THEMES.len();
            }
            KeyCode::Char('s') | KeyCode::Char('S') => {
                self.show_status = !self.show_status;
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => {
                self.quit = true;
            }
            _ => {}
        }
    }

    pub fn quit(&self) -> bool {
        self.quit
    }

    pub fn show_status(&self) -> bool {
        self.show_status
    }

    pub fn spring(&self) -> SpringConfig {
        self.spring
    }

    pub fn theme(&self) -> Theme {
        Theme::from_index(self.theme_index)
    }

    /// Current auto-gain scale; divide bar heights by it for relative rendering.
    pub fn level_scale(&self) -> f32 {
        self.scale
    }

    /// Bass-driven radiance in `0..=1`: the center glow intensity.
    pub fn radiance(&self) -> f32 {
        self.bass_energy.clamp(0.0, 1.0).sqrt()
    }

    /// Current left and right bar state.
    pub fn bands(&self) -> (&[Band; NUM_BANDS], &[Band; NUM_BANDS]) {
        (&self.left, &self.right)
    }

    /// Cheap fingerprint of everything that affects the rendered frame.
    ///
    /// Values are quantized to roughly terminal-cell resolution so the
    /// signature stays put while the physics micro-jitters, and only changes
    /// once something visible actually moved. `main` compares it against the
    /// previous frame to skip `terminal.draw` when the screen would be identical.
    pub fn frame_signature(&self) -> u64 {
        let mut hash = FrameHash::new();
        let scale = self.scale.max(MIN_SCALE);
        for i in 0..NUM_BANDS {
            for band in [&self.left[i], &self.right[i]] {
                // Rendered height relative to the auto-gain, capped at double
                // scale, in 1/256ths of a cell.
                let height = (band.pos / scale).clamp(0.0, 2.0);
                hash.write_i32((height * 256.0) as i32);
            }
        }
        hash.write_i32((scale * 256.0) as i32);
        hash.write_u32(self.theme_index as u32);
        hash.write_u32(self.spring.stiffness.to_bits());
        hash.write_u32(self.spring.damping.to_bits());
        hash.write_u32(self.show_status as u32);
        hash.write_i32((self.bass_energy.clamp(0.0, 1.0) * 255.0) as i32);
        hash.finish()
    }

    /// Test-only: forces every band to a given height so rendering can be checked
    /// without an audio device.
    #[cfg(test)]
    pub(crate) fn test_set_level(&mut self, level: f32) {
        for band in self.left.iter_mut().chain(self.right.iter_mut()) {
            band.pos = level;
        }
    }
}

/// FNV-1a 64-bit hasher used for [`App::frame_signature`].
struct FrameHash(u64);

impl FrameHash {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_u32(&mut self, value: u32) {
        for byte in value.to_le_bytes() {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn write_i32(&mut self, value: i32) {
        self.write_u32(value as u32);
    }

    fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new("test device".to_string())
    }

    #[test]
    fn device_name_is_exposed() {
        assert_eq!(app().device_name(), "test device");
    }

    #[test]
    fn radiance_tracks_bass_and_stays_in_range() {
        let mut a = app();
        assert_eq!(a.radiance(), 0.0);

        let bass = [1.0f32; NUM_BANDS];
        for _ in 0..120 {
            a.tick(&bass, &bass, 1.0 / 60.0);
        }
        assert!(a.radiance() > 0.0);
        assert!((0.0..=1.0).contains(&a.radiance()));
    }

    #[test]
    fn auto_gain_follows_the_loudest_bar_and_releases() {
        let mut a = app();
        let loud = [0.8f32; NUM_BANDS];
        for _ in 0..120 {
            a.tick(&loud, &loud, 1.0 / 60.0);
        }
        assert!(a.level_scale() > 0.5, "scale = {}", a.level_scale());

        let loudest_before = a.level_scale();
        let silent = [0.0f32; NUM_BANDS];
        for _ in 0..120 {
            a.tick(&silent, &silent, 1.0 / 60.0);
        }
        assert!(a.level_scale() < loudest_before);
        assert!(a.level_scale() >= MIN_SCALE);
    }

    #[test]
    fn spectral_tilt_lifts_high_bands() {
        let mut a = app();
        // With a flat input, the tilt makes the highest band the strongest.
        let flat = [0.5f32; NUM_BANDS];
        for _ in 0..120 {
            a.tick(&flat, &flat, 1.0 / 60.0);
        }
        let (left, _) = a.bands();
        assert!(left[NUM_BANDS - 1].target > left[0].target);
    }

    #[test]
    fn arrows_tune_and_clamp_the_spring() {
        let mut a = app();
        let start = a.spring().stiffness;
        a.handle_key(KeyCode::Up);
        assert_eq!(a.spring().stiffness, start + 20.0);

        for _ in 0..100 {
            a.handle_key(KeyCode::Up);
        }
        assert_eq!(a.spring().stiffness, 800.0);
        for _ in 0..100 {
            a.handle_key(KeyCode::Down);
        }
        assert_eq!(a.spring().stiffness, 20.0);

        for _ in 0..100 {
            a.handle_key(KeyCode::Right);
        }
        assert_eq!(a.spring().damping, 60.0);
        for _ in 0..100 {
            a.handle_key(KeyCode::Left);
        }
        assert_eq!(a.spring().damping, 1.0);
    }

    #[test]
    fn t_cycles_theme_and_wraps() {
        let mut a = app();
        let first = a.theme().name;
        for _ in 0..THEMES.len() {
            a.handle_key(KeyCode::Char('t'));
        }
        assert_eq!(a.theme().name, first);
    }

    #[test]
    fn s_toggles_status_and_q_quits() {
        let mut a = app();
        assert!(!a.show_status(), "status is hidden by default");
        a.handle_key(KeyCode::Char('s'));
        assert!(a.show_status());
        a.handle_key(KeyCode::Char('S'));
        assert!(!a.show_status());

        assert!(!a.quit());
        a.handle_key(KeyCode::Char('q'));
        assert!(a.quit());
    }

    #[test]
    fn frame_signature_is_stable_without_state_change() {
        let a = app();
        let first = a.frame_signature();
        assert_eq!(first, a.frame_signature());
        assert_eq!(first, a.frame_signature());
    }

    #[test]
    fn frame_signature_changes_after_tick_with_levels() {
        let mut a = app();
        let before = a.frame_signature();
        let loud = [0.6f32; NUM_BANDS];
        a.tick(&loud, &loud, 1.0 / 60.0);
        assert_ne!(before, a.frame_signature());
    }

    #[test]
    fn frame_signature_settles_under_persistent_noise() {
        let mut a = app();
        let mut sigs = Vec::new();
        // A tiny, fluctuating input like microphone noise.
        for i in 0..600 {
            let mut levels = [0.0f32; NUM_BANDS];
            let noise = 5e-5 + (i % 7) as f32 * 1e-5;
            levels[0] = noise;
            levels[10] = noise * 0.5;
            a.tick(&levels, &levels, 1.0 / 60.0);
            sigs.push(a.frame_signature());
        }
        let tail = &sigs[400..];
        let changes = tail.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert_eq!(changes, 0, "signature kept changing in steady noise");
    }

    #[test]
    fn frame_signature_changes_after_theme_key() {
        let mut a = app();
        let before = a.frame_signature();
        a.handle_key(KeyCode::Char('t'));
        assert_ne!(before, a.frame_signature());
    }
}
