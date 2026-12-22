//! Palettes and color blending used by the UI.

use ratatui::style::Color;

/// A named palette. Panels fade between `background` and their theme color.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    pub accent: Color,
    pub secondary: Color,
    pub dim: Color,
    /// Readable secondary text: labels, key hints and inactive buttons.
    pub muted: Color,
    pub background: Color,
    /// Primary readable foreground for search input and selected rows.
    pub text: Color,
    /// Raised neutral background for overlays and subtle bands.
    pub surface: Color,
}

/// Selectable palettes, cycled with `t`.
pub const THEMES: [Theme; 3] = [
    Theme {
        name: "Nord",
        accent: Color::Rgb(136, 192, 208),
        secondary: Color::Rgb(180, 142, 173),
        dim: Color::Rgb(76, 86, 106),
        muted: Color::Rgb(165, 178, 200),
        background: Color::Rgb(46, 52, 64),
        text: Color::Rgb(216, 222, 233),
        surface: Color::Rgb(70, 77, 91),
    },
    Theme {
        name: "Solarized",
        accent: Color::Rgb(38, 139, 210),
        secondary: Color::Rgb(211, 54, 130),
        dim: Color::Rgb(88, 110, 117),
        muted: Color::Rgb(147, 166, 178),
        background: Color::Rgb(0, 43, 54),
        text: Color::Rgb(238, 232, 213),
        surface: Color::Rgb(29, 68, 79),
    },
    Theme {
        name: "Mono",
        accent: Color::Rgb(220, 220, 220),
        secondary: Color::Rgb(160, 160, 160),
        dim: Color::Rgb(90, 90, 90),
        muted: Color::Rgb(180, 180, 180),
        background: Color::Reset,
        text: Color::Rgb(230, 230, 230),
        surface: Color::Rgb(60, 60, 60),
    },
];

impl Theme {
    /// Selects a palette, wrapping around.
    pub fn from_index(index: usize) -> Self {
        THEMES[index % THEMES.len()]
    }

    /// Index of the next palette when cycling with `t`.
    pub fn next_index(index: usize) -> usize {
        (index + 1) % THEMES.len()
    }

    /// The same palette faded toward its background: `alpha = 0` is invisible,
    /// `1` is unchanged. Used for panel open/close fades.
    pub fn faded(&self, alpha: f32) -> Theme {
        Theme {
            name: self.name,
            accent: blend(self.background, self.accent, alpha),
            secondary: blend(self.background, self.secondary, alpha),
            dim: blend(self.background, self.dim, alpha),
            muted: blend(self.background, self.muted, alpha),
            background: self.background,
            text: blend(self.background, self.text, alpha),
            surface: blend(self.background, self.surface, alpha),
        }
    }
}

/// Linear blend between two RGB colors: `t = 0` gives `from`, `t = 1` gives `to`.
/// Non-RGB colors snap at the halfway point.
pub fn blend(from: Color, to: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    match (from, to) {
        (Color::Rgb(fr, fg, fb), Color::Rgb(tr, tg, tb)) => {
            let lerp = |a: u8, b: u8| {
                let a = f32::from(a);
                let b = f32::from(b);
                (a + (b - a) * t).round() as u8
            };
            Color::Rgb(lerp(fr, tr), lerp(fg, tg), lerp(fb, tb))
        }
        _ => {
            if t < 0.5 {
                from
            } else {
                to
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Color = Color::Rgb(0, 10, 200);
    const B: Color = Color::Rgb(100, 20, 0);

    #[test]
    fn blend_at_endpoints_returns_inputs() {
        assert_eq!(blend(A, B, 0.0), A);
        assert_eq!(blend(A, B, 1.0), B);
    }

    #[test]
    fn blend_at_midpoint_lerps_channels() {
        assert_eq!(blend(A, B, 0.5), Color::Rgb(50, 15, 100));
        assert_eq!(
            blend(Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255), 0.5),
            Color::Rgb(128, 128, 128)
        );
    }

    #[test]
    fn blend_rounds_to_nearest_channel_value() {
        // 0 -> 255 at t = 0.2 is 51.0, at t = 0.1 is 25.5 -> 26.
        assert_eq!(
            blend(Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255), 0.2),
            Color::Rgb(51, 51, 51)
        );
        assert_eq!(
            blend(Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255), 0.1),
            Color::Rgb(26, 26, 26)
        );
    }

    #[test]
    fn blend_clamps_t() {
        assert_eq!(blend(A, B, -1.0), A);
        assert_eq!(blend(A, B, -0.001), A);
        assert_eq!(blend(A, B, 2.0), B);
        assert_eq!(blend(A, B, 1.001), B);
        // Non-RGB fallback is clamped too: a negative t behaves like 0.
        assert_eq!(blend(Color::Reset, A, -1.0), Color::Reset);
        assert_eq!(blend(Color::Reset, A, 2.0), A);
    }

    #[test]
    fn blend_non_rgb_snaps_at_halfway() {
        let reset = Color::Reset;
        assert_eq!(blend(reset, A, 0.0), reset);
        assert_eq!(blend(reset, A, 0.49), reset);
        assert_eq!(blend(reset, A, 0.5), A);
        assert_eq!(blend(reset, A, 1.0), A);
        assert_eq!(blend(A, reset, 0.49), A);
        assert_eq!(blend(A, reset, 0.5), reset);
    }

    #[test]
    fn theme_indexes_cycle() {
        assert_eq!(Theme::from_index(Theme::next_index(0)).name, "Solarized");
        assert_eq!(Theme::from_index(Theme::next_index(1)).name, "Mono");
        assert_eq!(Theme::from_index(Theme::next_index(2)).name, "Nord");
    }
}
