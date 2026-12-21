//! Runtime options resolved from CLI flags and defaults.

use std::time::Duration;

/// How history graphs are drawn, cycled with `g`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphStyle {
    #[default]
    Braille,
    Eighths,
    Quadrants,
    Legacy,
}

impl GraphStyle {
    /// Cycles in the order braille, eighths, quadrants, legacy.
    pub fn next(self) -> Self {
        match self {
            GraphStyle::Braille => GraphStyle::Eighths,
            GraphStyle::Eighths => GraphStyle::Quadrants,
            GraphStyle::Quadrants => GraphStyle::Legacy,
            GraphStyle::Legacy => GraphStyle::Braille,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            GraphStyle::Braille => "braille",
            GraphStyle::Eighths => "eighths",
            GraphStyle::Quadrants => "quadrants",
            GraphStyle::Legacy => "legacy",
        }
    }
}

/// Everything the app needs to know about how to run.
#[derive(Clone, Debug)]
pub struct Config {
    /// How often system metrics are sampled.
    pub interval: Duration,
    /// Whether UI transitions (fade/resize) are animated.
    pub animations: bool,
    /// Index into [`crate::theme::THEMES`].
    pub theme_index: usize,
    /// Glyphs used by the history graphs.
    pub graph_style: GraphStyle,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // 1 s keeps per-process sampling cheap while staying responsive.
            interval: Duration::from_millis(1000),
            animations: true,
            theme_index: 0,
            graph_style: GraphStyle::default(),
        }
    }
}
