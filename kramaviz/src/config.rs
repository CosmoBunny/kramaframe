//! Shared compile-time configuration for the visualizer.

/// FFT window size fed by the audio capture.
pub const FFT_SIZE: usize = 2048;

/// Number of spectrum bands rendered per channel.
pub const NUM_BANDS: usize = 60;

/// UI/audio poll interval in milliseconds.
pub const TICK_RATE_MS: u64 = 16;

/// Fixed physics timestep used by the spring integrator.
pub const FIXED_DT: f32 = 1.0 / 240.0;
