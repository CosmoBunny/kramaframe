//! Runtime options resolved from CLI flags and defaults.

use std::time::Duration;

/// Everything the app needs to know about how to run.
#[derive(Clone, Debug)]
pub struct Config {
    /// How often system metrics are sampled.
    pub interval: Duration,
    /// Whether UI transitions (fade/resize) are animated.
    pub animations: bool,
    /// Index into [`crate::theme::THEMES`].
    pub theme_index: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // 1 s keeps per-process sampling cheap while staying responsive.
            interval: Duration::from_millis(1000),
            animations: true,
            theme_index: 0,
        }
    }
}
