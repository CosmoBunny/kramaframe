//! Runtime options resolved from CLI flags and defaults, plus the saved
//! session layout.

use std::path::PathBuf;
use std::time::Duration;

use crate::layout::{Mode, Panel, PanelSet, Tiling};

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

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "braille" => Some(GraphStyle::Braille),
            "eighths" => Some(GraphStyle::Eighths),
            "quadrants" => Some(GraphStyle::Quadrants),
            "legacy" => Some(GraphStyle::Legacy),
            _ => None,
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
    /// Maximum animation redraws per second.
    pub frame_rate: u32,
    /// Whether to collect and print per-section timings.
    pub profile: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // 1 s keeps per-process sampling cheap while staying responsive.
            interval: Duration::from_millis(1000),
            animations: true,
            theme_index: 0,
            graph_style: GraphStyle::default(),
            // 60 fps keeps transitions smooth; the menu can lower it.
            frame_rate: 60,
            profile: false,
        }
    }
}

/// The parts of a run worth restoring: which panels are on and how they tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub panels: PanelSet,
    pub tiling: Tiling,
    pub focused: Panel,
    pub graph_style: GraphStyle,
    pub interval_ms: u64,
    pub frame_rate: u32,
}

impl Session {
    /// Line-based file form, easy to read and edit by hand.
    pub fn encode(&self) -> String {
        let panels: Vec<String> = self
            .panels
            .entries()
            .into_iter()
            .map(|(panel, mode)| format!("{}:{}", panel.name(), mode.name()))
            .collect();
        format!(
            "# kramatop session - delete this file to start fresh\n\
             layout = \"{}\"\n\
             panels = \"{}\"\n\
             focus = \"{}\"\n\
             graph_style = \"{}\"\n\
             interval_ms = \"{}\"\n\
             frame_rate = \"{}\"\n",
            self.tiling.encode(),
            panels.join(","),
            self.focused.name(),
            self.graph_style.name(),
            self.interval_ms,
            self.frame_rate
        )
    }

    /// Parses [`Session::encode`]. Unknown keys are ignored; a layout that
    /// does not match the saved panels falls back to the default tiling.
    pub fn decode(text: &str) -> Option<Self> {
        let mut layout = None;
        let mut panels = None;
        let mut focus = None;
        let mut graph_style = None;
        let mut interval_ms = None;
        let mut frame_rate = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            match key.trim() {
                "layout" => layout = Tiling::decode(value),
                "panels" => panels = decode_panels(value),
                "focus" => focus = Panel::parse(value),
                "graph_style" => graph_style = GraphStyle::parse(value),
                "interval_ms" => interval_ms = value.parse::<u64>().ok(),
                "frame_rate" => frame_rate = value.parse::<u32>().ok(),
                _ => {}
            }
        }
        let panels = panels?;
        let tiling = layout
            .filter(|tree| tree.matches(&panels))
            .unwrap_or_else(|| Tiling::default_for(&panels, false));
        let focused = focus
            .filter(|panel| panels.is_shown(*panel))
            .or_else(|| panels.entries().first().map(|(panel, _)| *panel))?;
        let defaults = Config::default();
        Some(Self {
            panels,
            tiling,
            focused,
            graph_style: graph_style.unwrap_or_default(),
            interval_ms: interval_ms
                .unwrap_or(defaults.interval.as_millis() as u64)
                .max(50),
            frame_rate: frame_rate.unwrap_or(defaults.frame_rate).clamp(1, 240),
        })
    }
}

fn decode_panels(value: &str) -> Option<PanelSet> {
    let mut set = PanelSet::empty();
    if value.trim().is_empty() {
        return Some(set);
    }
    for entry in value.split(',') {
        let (panel, mode) = entry.trim().split_once(':')?;
        set.set(Panel::parse(panel.trim())?, Mode::parse(mode.trim())?);
    }
    Some(set)
}

/// Default location: `$XDG_CONFIG_HOME/kramatop/config.toml`, else
/// `~/.config/kramatop/config.toml`.
pub fn default_session_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("kramatop").join("config.toml"))
}

/// Reads and writes the session file. A `None` path disables persistence.
#[derive(Clone, Debug, Default)]
pub struct SessionStore {
    path: Option<PathBuf>,
}

impl SessionStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Option<Session> {
        let text = std::fs::read_to_string(self.path.as_deref()?).ok()?;
        Session::decode(&text)
    }

    /// Writes atomically so a crash never leaves a half-written session.
    pub fn save(&self, session: &Session) {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let temp = path.with_extension("toml.tmp");
        if std::fs::write(&temp, session.encode()).is_ok() {
            let _ = std::fs::rename(&temp, path);
        }
    }
}
