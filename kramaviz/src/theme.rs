//! Color themes used by the bars.

use ratatui::style::Color;

/// A visualizer palette: a display name and the edge color of the spectrum.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    pub edge: (u8, u8, u8),
}

/// All selectable themes, cycled with `t`.
pub const THEMES: [Theme; 7] = [
    Theme {
        name: "Cyan",
        edge: (0, 255, 255),
    },
    Theme {
        name: "Aurora Red",
        edge: (255, 65, 54),
    },
    Theme {
        name: "Medium Purple",
        edge: (147, 112, 219),
    },
    Theme {
        name: "Orange",
        edge: (255, 165, 0),
    },
    Theme {
        name: "Hot Pink",
        edge: (255, 105, 180),
    },
    Theme {
        name: "Emerald",
        edge: (80, 200, 120),
    },
    Theme {
        name: "Gold",
        edge: (255, 215, 0),
    },
];

impl Theme {
    /// Selects a theme, wrapping around.
    pub fn from_index(index: usize) -> Self {
        THEMES[index % THEMES.len()]
    }
}

/// Center-to-edge color ramp: the middle of the spectrum glows toward white
/// as bass radiance rises, and the glow spreads outward.
#[derive(Clone, Copy, Debug)]
pub struct Gradient {
    pub start: (f32, f32, f32),
    pub end: (f32, f32, f32),
    pub spread_power: f32,
}

impl Gradient {
    /// Builds the ramp for `theme` from the current bass `radiance` (0..=1).
    pub fn from_radiance(theme: &Theme, radiance: f32) -> Self {
        let end = (
            theme.edge.0 as f32,
            theme.edge.1 as f32,
            theme.edge.2 as f32,
        );

        // Low bass keeps the center at the edge color; a bass hit pulls it
        // toward white so the glow blooms outward from the middle.
        let blend = radiance.clamp(0.0, 1.0);
        let start = blend_toward_white(end, blend);

        Self {
            start,
            end,
            spread_power: 1.0 + radiance * 1.2,
        }
    }

    /// Color at `ratio` (0 = center, 1 = edge) along the ramp.
    pub fn at(&self, ratio: f32) -> Color {
        let warp = ratio.clamp(0.0, 1.0).powf(self.spread_power);
        Color::Rgb(
            lerp_channel(self.start.0, self.end.0, warp),
            lerp_channel(self.start.1, self.end.1, warp),
            lerp_channel(self.start.2, self.end.2, warp),
        )
    }
}

/// Blends `color` toward white by `blend` (0 = unchanged, 1 = white).
fn blend_toward_white(color: (f32, f32, f32), blend: f32) -> (f32, f32, f32) {
    let target = 255.0;
    (
        color.0 + (target - color.0) * blend,
        color.1 + (target - color.1) * blend,
        color.2 + (target - color.2) * blend,
    )
}

/// Linear interpolation from `start` to `end`, clamped and truncated to `u8`.
fn lerp_channel(start: f32, end: f32, warp: f32) -> u8 {
    (start + (end - start) * warp).clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_index_wraps_around() {
        assert_eq!(Theme::from_index(0).name, THEMES[0].name);
        assert_eq!(Theme::from_index(THEMES.len()).name, THEMES[0].name);
        assert_eq!(
            Theme::from_index(THEMES.len() + 3).name,
            THEMES[3].name
        );
    }

    #[test]
    fn at_zero_is_start_color() {
        let theme = THEMES[0];
        let gradient = Gradient::from_radiance(&theme, 1.0);
        let expected = (
            gradient.start.0 as u8,
            gradient.start.1 as u8,
            gradient.start.2 as u8,
        );
        assert_eq!(
            gradient.at(0.0),
            Color::Rgb(expected.0, expected.1, expected.2)
        );
    }

    #[test]
    fn at_one_is_edge_color() {
        for &theme in &THEMES {
            for radiance in [0.0, 0.5, 1.0] {
                let gradient = Gradient::from_radiance(&theme, radiance);
                assert_eq!(
                    gradient.at(1.0),
                    Color::Rgb(theme.edge.0, theme.edge.1, theme.edge.2)
                );
            }
        }
    }

    #[test]
    fn higher_radiance_never_darkens_center() {
        for &theme in &THEMES {
            let low = Gradient::from_radiance(&theme, 0.0);
            let mid = Gradient::from_radiance(&theme, 0.5);
            let high = Gradient::from_radiance(&theme, 1.0);
            for (dimmer, brighter) in [(&low, &mid), (&mid, &high), (&low, &high)] {
                let center_dimmer = dimmer.at(0.0);
                let center_brighter = brighter.at(0.0);
                if let (Color::Rgb(dr, dg, db), Color::Rgb(br, bg, bb)) =
                    (center_dimmer, center_brighter)
                {
                    assert!(br >= dr, "red channel darkened: {dr} -> {br}");
                    assert!(bg >= dg, "green channel darkened: {dg} -> {bg}");
                    assert!(bb >= db, "blue channel darkened: {db} -> {bb}");
                } else {
                    panic!("gradient should always produce RGB colors");
                }
            }
        }
    }
}
