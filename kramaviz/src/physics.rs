//! Gravity-style spring physics for a single spectrum band.

use crate::config::FIXED_DT;

/// Tuning for the spring that pulls a band toward its audio target.
#[derive(Clone, Copy, Debug)]
pub struct SpringConfig {
    /// How strongly the target pulls the band (gravity).
    pub stiffness: f32,
    /// Velocity loss per second; higher settles faster.
    pub damping: f32,
}

impl Default for SpringConfig {
    fn default() -> Self {
        // stiffness 180 / damping 16 -> damping ratio ~0.6:
        // a fast attack with a small overshoot that settles quickly, so bars
        // don't slam the top of the screen on every beat.
        Self {
            stiffness: 180.0,
            damping: 16.0,
        }
    }
}

/// One bar: its current height, velocity and the level it is pulled toward.
#[derive(Clone, Copy, Debug, Default)]
pub struct Band {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
}

impl Band {
    /// Advances the band by `dt` seconds toward `target`.
    pub fn step(&mut self, target: f32, cfg: &SpringConfig, dt: f32) {
        self.target = target;

        // Semi-implicit Euler with exponential damping:
        //   force = (target - pos) * stiffness
        //   vel  += force * dt
        //   vel  *= exp(-damping * dt)   // exact drag over the step
        //   pos  += vel * dt
        let force = (target - self.pos) * cfg.stiffness;
        self.vel += force * dt;
        self.vel *= (-cfg.damping * dt).exp();
        self.pos += self.vel * dt;
    }
}

/// Accumulates variable frame time and emits fixed physics substeps.
#[derive(Debug, Default)]
pub struct Integrator {
    accumulator: f32,
}

impl Integrator {
    /// Calls `step` for every whole fixed timestep contained in `dt`.
    pub fn advance(&mut self, dt: f32, mut step: impl FnMut(f32)) {
        // Cap a single frame so a stall (debugger, resize, ...) cannot
        // inject a huge burst of substeps.
        self.accumulator += dt.clamp(0.0, 0.1);

        while self.accumulator >= FIXED_DT {
            step(FIXED_DT);
            self.accumulator -= FIXED_DT;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_converges_to_target() {
        let cfg = SpringConfig::default();
        let mut band = Band::default();

        for _ in 0..(10 * 240) {
            band.step(1.0, &cfg, FIXED_DT);
        }

        assert!((band.pos - 1.0).abs() < 1e-3, "pos = {}", band.pos);
        assert!(band.vel.abs() < 1e-3, "vel = {}", band.vel);
        assert_eq!(band.target, 1.0);
    }

    #[test]
    fn underdamped_spring_overshoots_once() {
        let cfg = SpringConfig {
            stiffness: 180.0,
            damping: 2.0,
        };
        let mut band = Band::default();

        let mut overshot = false;
        let mut returned = false;
        for _ in 0..(5 * 240) {
            band.step(1.0, &cfg, FIXED_DT);
            if band.pos > 1.0 {
                overshot = true;
            } else if overshot && band.pos < 1.0 {
                returned = true;
                break;
            }
        }

        assert!(overshot, "expected the band to pass its target");
        assert!(returned, "expected the band to swing back below its target");
    }

    #[test]
    fn large_dt_stays_finite() {
        let cfg = SpringConfig::default();

        for dt in [0.1, 1.0, 10.0, 1_000.0] {
            let mut band = Band {
                pos: 0.25,
                vel: 3.0,
                target: 0.0,
            };
            for _ in 0..8 {
                band.step(1.0, &cfg, dt);
            }
            assert!(band.pos.is_finite(), "pos not finite for dt = {dt}");
            assert!(band.vel.is_finite(), "vel not finite for dt = {dt}");
        }
    }

    #[test]
    fn integrator_emits_whole_fixed_steps() {
        let mut integrator = Integrator::default();
        let mut steps = 0usize;
        let mut total = 0.0f32;

        integrator.advance(5.5 * FIXED_DT, |dt| {
            steps += 1;
            total += dt;
        });

        assert_eq!(steps, 5);
        assert!((total - 5.0 * FIXED_DT).abs() < 1e-6);

        // Leftover time is carried into the next frame.
        integrator.advance(FIXED_DT, |_| steps += 1);
        assert_eq!(steps, 6);
    }

    #[test]
    fn integrator_clamps_large_dt() {
        let mut integrator = Integrator::default();
        let mut steps = 0usize;

        integrator.advance(10.0, |_| steps += 1);

        // dt is capped at 0.1s instead of the full 10s (which would be ~2400).
        // Repeated subtraction of FIXED_DT rounds down, so 23 or 24 substeps.
        assert!((23..=24).contains(&steps), "steps = {steps}");
    }
}
