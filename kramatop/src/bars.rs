//! Smoothed bar values: every metric that is drawn as a block bar eases from
//! its previously displayed value to the newest sample over one refresh
//! interval.

use crate::metrics::SystemSnapshot;

/// The bar values shown on a frame, all normalised to `0..=1`.
#[derive(Clone, Debug, Default)]
pub struct BarValues {
    pub cpu_total: f32,
    pub cpu_cores: Vec<f32>,
    pub ram: f32,
    pub swap: f32,
    pub cached: f32,
    pub gpu: f32,
}

impl BarValues {
    pub fn from_snapshot(snapshot: &SystemSnapshot) -> Self {
        Self {
            cpu_total: unit(snapshot.cpu.total),
            cpu_cores: snapshot.cpu.cores.iter().map(|&v| unit(v)).collect(),
            ram: ratio(snapshot.memory.used, snapshot.memory.total),
            swap: ratio(snapshot.memory.swap_used, snapshot.memory.swap_total),
            cached: ratio(snapshot.memory.cached, snapshot.memory.total),
            gpu: unit(snapshot.gpu.usage.unwrap_or(0.0)),
        }
    }
}

/// Previous target and next target for the shared bar transition.
pub struct Bars {
    from: BarValues,
    to: BarValues,
}

impl Bars {
    pub fn new(snapshot: &SystemSnapshot) -> Self {
        let values = BarValues::from_snapshot(snapshot);
        Self {
            from: values.clone(),
            to: values,
        }
    }

    /// Captures the currently displayed values as the new start and the
    /// snapshot as the new target.
    pub fn retarget(&mut self, displayed: &BarValues, snapshot: &SystemSnapshot) {
        self.from = displayed.clone();
        self.to = BarValues::from_snapshot(snapshot);
    }

    /// Writes the eased values at `t` (`0` = previous, `1` = target) into
    /// `out`, reusing its core buffer so frames do not allocate.
    pub fn interpolate(&self, t: f32, out: &mut BarValues) {
        let t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            1.0
        };
        out.cpu_total = lerp(self.from.cpu_total, self.to.cpu_total, t);
        out.cpu_cores.clear();
        out.cpu_cores
            .extend(self.to.cpu_cores.iter().enumerate().map(|(i, &b)| {
                let a = self.from.cpu_cores.get(i).copied().unwrap_or(b);
                lerp(a, b, t)
            }));
        out.ram = lerp(self.from.ram, self.to.ram, t);
        out.swap = lerp(self.from.swap, self.to.swap, t);
        out.cached = lerp(self.from.cached, self.to.cached, t);
        out.gpu = lerp(self.from.gpu, self.to.gpu, t);
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn unit(value: f32) -> f32 {
    sanitize(value)
}

/// Clamps to `0..=1`, mapping NaN and infinities to zero.
pub fn sanitize(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Percentage in `0..=100`, rounded for display.
pub fn percent(value: f32) -> u32 {
    (sanitize(value) * 100.0).round() as u32
}

/// Eighth-block steps of a bar of `width` cells: 8 steps per cell.
pub fn bar_steps(value: f32, width: u16) -> u16 {
    if width == 0 {
        return 0;
    }
    (sanitize(value) * f32::from(width) * 8.0).round() as u16
}

fn ratio(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used as f64 / total as f64).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{CpuSnapshot, MemorySnapshot};

    fn snapshot(cpu: f32, ram: u64, gpu: Option<f32>) -> SystemSnapshot {
        SystemSnapshot {
            cpu: CpuSnapshot {
                total: cpu,
                cores: vec![cpu / 2.0, cpu],
                ..CpuSnapshot::default()
            },
            memory: MemorySnapshot {
                total: 100,
                used: ram,
                cached: 10,
                swap_total: 100,
                swap_used: 20,
                ..MemorySnapshot::default()
            },
            gpu: crate::metrics::GpuSnapshot {
                usage: gpu,
                ..Default::default()
            },
            ..SystemSnapshot::default()
        }
    }

    #[test]
    fn visible_helpers_match_bar_rounding() {
        assert_eq!(percent(0.604), 60);
        assert_eq!(percent(0.606), 61);
        assert_eq!(percent(f32::NAN), 0);
        assert_eq!(bar_steps(0.5, 4), 16);
        assert_eq!(bar_steps(0.5, 0), 0);
        assert_eq!(bar_steps(2.0, 4), 32);
        assert_eq!(bar_steps(f32::INFINITY, 4), 0);
    }

    #[test]
    fn interpolation_glides_between_targets() {
        let old = snapshot(0.0, 10, Some(0.0));
        let new = snapshot(1.0, 90, Some(1.0));
        let mut bars = Bars::new(&old);
        let mut shown = BarValues::from_snapshot(&old);
        bars.retarget(&shown, &new);

        bars.interpolate(0.0, &mut shown);
        assert_eq!(shown.cpu_total, 0.0);
        bars.interpolate(0.5, &mut shown);
        assert!((shown.cpu_total - 0.5).abs() < 1e-6);
        assert!((shown.cpu_cores[0] - 0.25).abs() < 1e-6);
        assert!((shown.ram - 0.5).abs() < 1e-6);
        assert!((shown.gpu - 0.5).abs() < 1e-6);
        bars.interpolate(1.0, &mut shown);
        assert!((shown.cpu_total - 1.0).abs() < 1e-6);
        assert!((shown.ram - 0.9).abs() < 1e-6);
    }

    #[test]
    fn new_cores_appear_at_their_target_value() {
        let old = snapshot(0.5, 50, None);
        let mut new = snapshot(0.5, 50, None);
        new.cpu.cores.push(0.9);
        let bars = {
            let mut bars = Bars::new(&old);
            let shown = BarValues::from_snapshot(&old);
            bars.retarget(&shown, &new);
            bars
        };
        let mut out = BarValues::from_snapshot(&old);
        bars.interpolate(0.0, &mut out);
        assert_eq!(out.cpu_cores.len(), 3);
        assert!((out.cpu_cores[2] - 0.9).abs() < 1e-6);
    }
}
