//! Dynamic tiling tree: visible panels are leaves, internal nodes are splits.
//!
//! Every panel rectangle is derived from the tree and the terminal body, so a
//! layout always fills the screen exactly: no gaps, no overlaps, no floating
//! boxes. Resizing adjusts a split ratio; moving a panel swaps two leaves.

use ratatui::layout::Rect;

use super::{Dir, MIN_HEIGHT, MIN_WIDTH, Mode, PANEL_COUNT, Panel, PanelSet};

/// Smallest/largest share a split can give its first child. Ratios outside
/// this range would collapse the other side below a usable size.
pub const MIN_RATIO: f32 = 0.08;
pub const MAX_RATIO: f32 = 0.92;

use super::PANEL_ORDER;

/// Which way a split divides its rectangle. `Columns` produces left/right
/// children; `Rows` produces top/bottom children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    Columns,
    Rows,
}

impl Split {
    fn name(self) -> &'static str {
        match self {
            Split::Columns => "cols",
            Split::Rows => "rows",
        }
    }

    /// The same split rotated by 90 degrees.
    pub fn other(self) -> Self {
        match self {
            Split::Columns => Split::Rows,
            Split::Rows => Split::Columns,
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "cols" => Some(Split::Columns),
            "rows" => Some(Split::Rows),
            _ => None,
        }
    }

    fn size(self, rect: Rect) -> u16 {
        match self {
            Split::Columns => rect.width,
            Split::Rows => rect.height,
        }
    }
}

/// A tiling of the visible panels.
#[derive(Clone, Debug, PartialEq)]
pub enum Tiling {
    /// No visible panels.
    Empty,
    Leaf(Panel),
    Split {
        split: Split,
        /// Share of the first child, between [`MIN_RATIO`] and [`MAX_RATIO`].
        ratio: f32,
        first: Box<Tiling>,
        second: Box<Tiling>,
    },
}

/// Describes the split boundary a panel shares with a neighbour in a
/// direction, as found while walking the tree.
struct Boundary {
    path: Vec<usize>,
    /// Ratio change when the named edge moves in that direction.
    sign: f32,
    ratio: f32,
    /// Width/height of the split rectangle, for one-cell steps.
    size: u16,
}

impl Tiling {
    /// Balanced tree for a fresh panel set, matching the old adaptive layout:
    /// modules above (2/3) and the process table below (1/3). Four modules
    /// form a 2x2 grid; narrow terminals stack the modules vertically.
    pub fn default_for(set: &PanelSet, narrow: bool) -> Self {
        let modules: Vec<Panel> = PANEL_ORDER
            .iter()
            .copied()
            .filter(|panel| set.is_shown(*panel))
            .collect();
        let modules = modules_tree(&modules, narrow);
        match (modules, set.is_shown(Panel::Process)) {
            (Some(tree), true) => {
                Self::split(Split::Rows, 2.0 / 3.0, tree, Self::Leaf(Panel::Process))
            }
            (Some(tree), false) => tree,
            (None, true) => Self::Leaf(Panel::Process),
            (None, false) => Self::Empty,
        }
    }

    fn split(split: Split, ratio: f32, first: Tiling, second: Tiling) -> Self {
        Self::Split {
            split,
            ratio: ratio.clamp(MIN_RATIO, MAX_RATIO),
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Every visible panel in tree order.
    pub fn panels(&self) -> Vec<Panel> {
        let mut out = Vec::new();
        self.collect_panels(&mut out);
        out
    }

    fn collect_panels(&self, out: &mut Vec<Panel>) {
        match self {
            Tiling::Empty => {}
            Tiling::Leaf(panel) => out.push(*panel),
            Tiling::Split { first, second, .. } => {
                first.collect_panels(out);
                second.collect_panels(out);
            }
        }
    }

    pub fn contains(&self, panel: Panel) -> bool {
        match self {
            Tiling::Empty => false,
            Tiling::Leaf(current) => *current == panel,
            Tiling::Split { first, second, .. } => first.contains(panel) || second.contains(panel),
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Tiling::Empty)
    }
    /// Whether the tree holds exactly the visible panels of `set`.
    pub fn matches(&self, set: &PanelSet) -> bool {
        let mut panels = self.panels();
        panels.sort_by_key(|panel| panel.index());
        panels.dedup();
        let mut shown: Vec<Panel> = (0..PANEL_COUNT)
            .filter_map(|index| Panel::ALL.get(index).copied())
            .filter(|panel| set.is_shown(*panel))
            .collect();
        shown.sort_by_key(|panel| panel.index());
        panels == shown
    }

    /// Panel rectangles that exactly tile `area`. Hidden panels get a zero
    /// rect; the app anchors those at their last centre for the fade-out.
    pub fn rects(&self, area: Rect) -> [Rect; PANEL_COUNT] {
        let mut out = [Rect::default(); PANEL_COUNT];
        self.collect_rects(area, &mut out);
        out
    }

    fn collect_rects(&self, area: Rect, out: &mut [Rect; PANEL_COUNT]) {
        match self {
            Tiling::Empty => {}
            Tiling::Leaf(panel) => out[panel.index()] = area,
            Tiling::Split {
                split,
                ratio,
                first,
                second,
            } => {
                let (a, b) = split_rects(*split, *ratio, area);
                first.collect_rects(a, out);
                second.collect_rects(b, out);
            }
        }
    }

    /// Like [`Tiling::reconcile`], but a newly shown panel splits the focused
    /// container when it is visible. That keeps the arrangement anchored to
    /// the box the user is looking at instead of the largest one.
    pub fn reconcile_focused(
        &self,
        set: &PanelSet,
        narrow: bool,
        area: Rect,
        focus: Option<Panel>,
    ) -> Self {
        let mut tree = self.pruned(set);
        for panel in Panel::ALL {
            if set.is_shown(panel) && !tree.contains(panel) {
                tree = tree.insert(panel, area, narrow, focus);
            }
        }
        if tree.is_empty() && Panel::ALL.iter().any(|panel| set.is_shown(*panel)) {
            return Self::default_for(set, narrow);
        }
        tree
    }

    fn pruned(&self, set: &PanelSet) -> Self {
        match self {
            Tiling::Empty => Self::Empty,
            Tiling::Leaf(panel) => {
                if set.is_shown(*panel) {
                    self.clone()
                } else {
                    Self::Empty
                }
            }
            Tiling::Split {
                split,
                ratio,
                first,
                second,
            } => {
                let first = first.pruned(set);
                let second = second.pruned(set);
                match (first, second) {
                    (Tiling::Empty, other) | (other, Tiling::Empty) => other,
                    (first, second) => Self::split(*split, *ratio, first, second),
                }
            }
        }
    }

    fn insert(&self, panel: Panel, area: Rect, narrow: bool, focus: Option<Panel>) -> Self {
        if self.is_empty() {
            return Self::Leaf(panel);
        }
        let rects = self.rects(area);
        // The focused container is where the user expects the new box, so it
        // wins over the largest one. Fall back to the largest leaf.
        let target = focus
            .filter(|panel| self.contains(*panel))
            .or_else(|| {
                self.panels()
                    .into_iter()
                    .filter(|current| panel == Panel::Process || *current != Panel::Process)
                    .max_by_key(|current| {
                        let rect = rects[current.index()];
                        (rect.width as u32) * (rect.height as u32)
                    })
            })
            .unwrap_or_else(|| self.panels()[0]);
        let path = self.path_to(target).unwrap_or_default();
        let rect = rects[target.index()];
        let split = self.split_for(&path, rect, narrow);
        self.split_leaf(&path, split, 0.5, Self::Leaf(panel))
    }

    fn path_to(&self, panel: Panel) -> Option<Vec<usize>> {
        fn walk(node: &Tiling, panel: Panel, path: &mut Vec<usize>) -> bool {
            match node {
                Tiling::Empty => false,
                Tiling::Leaf(current) => *current == panel,
                Tiling::Split { first, second, .. } => {
                    path.push(0);
                    if walk(first, panel, path) {
                        return true;
                    }
                    path.pop();
                    path.push(1);
                    if walk(second, panel, path) {
                        return true;
                    }
                    path.pop();
                    false
                }
            }
        }
        let mut path = Vec::new();
        if walk(self, panel, &mut path) {
            Some(path)
        } else {
            None
        }
    }

    fn node_at(&self, path: &[usize]) -> Option<&Tiling> {
        let mut node = self;
        for step in path {
            match node {
                Tiling::Split { first, second, .. } => {
                    node = if *step == 0 { first } else { second };
                }
                _ => return None,
            }
        }
        Some(node)
    }

    /// Orientation for a new container carved out of the leaf at `path`.
    ///
    /// A tall box always stacks. Otherwise the split alternates with the
    /// parent one, which turns a wide terminal into a balanced grid instead
    /// of an ever-growing row of narrow columns. The root of a wide screen
    /// starts side by side.
    fn split_for(&self, path: &[usize], rect: Rect, narrow: bool) -> Split {
        if narrow || rect.height > rect.width {
            return Split::Rows;
        }
        if path.is_empty() {
            return Split::Columns;
        }
        match self.node_at(&path[..path.len() - 1]) {
            Some(Tiling::Split {
                split: Split::Columns,
                ..
            }) => Split::Rows,
            Some(Tiling::Split {
                split: Split::Rows, ..
            }) => Split::Columns,
            _ => Split::Columns,
        }
    }

    /// Rectangle of the node at `path` inside `area`.
    fn rect_at(&self, path: &[usize], area: Rect) -> Rect {
        let mut rect = area;
        let mut node = self;
        for step in path {
            let Tiling::Split {
                split,
                ratio,
                first,
                second,
            } = node
            else {
                break;
            };
            let (a, b) = split_rects(*split, *ratio, rect);
            if *step == 0 {
                rect = a;
                node = first;
            } else {
                rect = b;
                node = second;
            }
        }
        rect
    }

    fn set_split(&mut self, path: &[usize], split: Split) -> bool {
        if path.is_empty() {
            if let Tiling::Split { split: current, .. } = self {
                *current = split;
                return true;
            }
            return false;
        }
        let (step, rest) = path.split_first().expect("path is not empty");
        let Tiling::Split { first, second, .. } = self else {
            return false;
        };
        let child = if *step == 0 { first } else { second };
        child.set_split(rest, split)
    }

    /// Rotates the split that contains `panel` when both of its children are
    /// nearly the same area (`min_share` of the larger one). Rotating keeps
    /// the areas, only their shape changes, so unbalanced splits are left
    /// alone to avoid turning a thin strip into a thin sliver the other way.
    pub fn rotate_focused(&mut self, panel: Panel, area: Rect, min_share: f32) -> bool {
        let Some(path) = self.path_to(panel) else {
            return false;
        };
        if path.is_empty() {
            return false;
        }
        let parent = &path[..path.len() - 1];
        let Some(Tiling::Split { split, ratio, .. }) = self.node_at(parent) else {
            return false;
        };
        let (split, ratio) = (*split, *ratio);
        let rect = self.rect_at(parent, area);
        let (first, second) = split_rects(split, ratio, rect);
        let area_of = |rect: Rect| u32::from(rect.width) * u32::from(rect.height);
        let (small, large) = {
            let (a, b) = (area_of(first), area_of(second));
            (a.min(b) as f32, a.max(b) as f32)
        };
        if large == 0.0 || small < min_share * large {
            return false;
        }
        self.set_split(parent, split.other())
    }

    fn split_leaf(&self, path: &[usize], split: Split, ratio: f32, added: Tiling) -> Self {
        match (path.split_first(), self) {
            (None, _) => Self::split(split, ratio, self.clone(), added),
            (
                Some((step, rest)),
                Tiling::Split {
                    split: current,
                    ratio: current_ratio,
                    first,
                    second,
                },
            ) => {
                let (first, second) = if *step == 0 {
                    (
                        first.split_leaf(rest, split, ratio, added),
                        (**second).clone(),
                    )
                } else {
                    (
                        (**first).clone(),
                        second.split_leaf(rest, split, ratio, added),
                    )
                };
                Self::split(*current, *current_ratio, first, second)
            }
            _ => self.clone(),
        }
    }

    /// Sets the ratio of the split node at `path` (empty = this node).
    fn set_ratio(&mut self, path: &[usize], ratio: f32) -> bool {
        if path.is_empty() {
            let Tiling::Split { ratio: current, .. } = self else {
                return false;
            };
            *current = ratio.clamp(MIN_RATIO, MAX_RATIO);
            return true;
        }
        let (step, rest) = path.split_first().expect("path is not empty");
        let Tiling::Split { first, second, .. } = self else {
            return false;
        };
        let child = if *step == 0 { first } else { second };
        child.set_ratio(rest, ratio)
    }

    fn boundary(&self, panel: Panel, dir: Dir, area: Rect) -> Option<Boundary> {
        fn walk(
            node: &Tiling,
            panel: Panel,
            dir: Dir,
            area: Rect,
            path: &mut Vec<usize>,
        ) -> Option<Boundary> {
            let Tiling::Split {
                split,
                ratio,
                first,
                second,
            } = node
            else {
                return None;
            };
            if !first.contains(panel) && !second.contains(panel) {
                return None;
            }
            let (first_area, second_area) = split_rects(*split, *ratio, area);
            for (step, child, child_area) in [(0, first, first_area), (1, second, second_area)] {
                path.push(step);
                if let Some(boundary) = walk(child, panel, dir, child_area, path) {
                    return Some(boundary);
                }
                path.pop();
            }

            let axis_matches = matches!(
                (split, dir),
                (Split::Columns, Dir::Left | Dir::Right) | (Split::Rows, Dir::Up | Dir::Down)
            );
            if !axis_matches {
                return None;
            }
            let sign = match dir {
                Dir::Left | Dir::Up => -1.0,
                Dir::Right | Dir::Down => 1.0,
            };
            let on_near_side = matches!(dir, Dir::Left | Dir::Up) && second.contains(panel)
                || matches!(dir, Dir::Right | Dir::Down) && first.contains(panel);
            if !on_near_side {
                return None;
            }
            Some(Boundary {
                path: path.clone(),
                sign,
                ratio: *ratio,
                size: split.size(area),
            })
        }
        walk(self, panel, dir, area, &mut Vec::new())
    }

    /// Whether the named edge of `panel` is an adjustable internal split.
    pub fn has_boundary(&self, panel: Panel, dir: Dir, area: Rect) -> bool {
        self.boundary(panel, dir, area).is_some()
    }

    /// Ratio of the boundary in `dir`, for mouse drag baselines.
    pub fn boundary_ratio(&self, panel: Panel, dir: Dir, area: Rect) -> Option<f32> {
        self.boundary(panel, dir, area)
            .map(|boundary| boundary.ratio)
    }

    /// Moves a boundary by `cells` cells in `dir`. `base` overrides the
    /// starting ratio so a mouse drag stays relative to its press point.
    pub fn adjust_boundary(
        &mut self,
        panel: Panel,
        dir: Dir,
        cells: i32,
        area: Rect,
        base: Option<f32>,
    ) -> bool {
        // The arrow names an edge. If that edge is pinned to the terminal,
        // move the opposite shared edge the other way instead, which shrinks
        // the panel: Shift+Left on a leftmost panel narrows it from the right.
        let (dir, cells, base) = if self.boundary(panel, dir, area).is_some() {
            (dir, cells, base)
        } else {
            let opposite = dir.opposite();
            if self.boundary(panel, opposite, area).is_none() {
                return false;
            }
            (opposite, -cells, None)
        };
        let Some(boundary) = self.boundary(panel, dir, area) else {
            return false;
        };
        if boundary.size == 0 {
            return false;
        }
        let ratio = base.unwrap_or(boundary.ratio)
            + boundary.sign * cells as f32 / f32::from(boundary.size);
        self.set_ratio(&boundary.path, ratio)
    }

    /// Nearest visible panel in `dir`, preferring one that shares the edge.
    pub fn neighbor(&self, panel: Panel, dir: Dir, area: Rect) -> Option<Panel> {
        let rects = self.rects(area);
        let current = rects[panel.index()];
        if current.width == 0 || current.height == 0 {
            return None;
        }
        let mut best: Option<(i32, Panel)> = None;
        for other in self.panels() {
            if other == panel {
                continue;
            }
            let rect = rects[other.index()];
            let (primary, perpendicular, touching) = match dir {
                Dir::Left => (
                    i32::from(current.x) - i32::from(rect.right()),
                    gap(
                        i32::from(rect.y),
                        i32::from(rect.bottom()),
                        i32::from(current.y),
                        i32::from(current.bottom()),
                    ),
                    rect.right() == current.x
                        && spans_overlap(rect.y, rect.bottom(), current.y, current.bottom()),
                ),
                Dir::Right => (
                    i32::from(rect.x) - i32::from(current.right()),
                    gap(
                        i32::from(rect.y),
                        i32::from(rect.bottom()),
                        i32::from(current.y),
                        i32::from(current.bottom()),
                    ),
                    rect.x == current.right()
                        && spans_overlap(rect.y, rect.bottom(), current.y, current.bottom()),
                ),
                Dir::Up => (
                    i32::from(current.y) - i32::from(rect.bottom()),
                    gap(
                        i32::from(rect.x),
                        i32::from(rect.right()),
                        i32::from(current.x),
                        i32::from(current.right()),
                    ),
                    rect.bottom() == current.y
                        && spans_overlap(rect.x, rect.right(), current.x, current.right()),
                ),
                Dir::Down => (
                    i32::from(rect.y) - i32::from(current.bottom()),
                    gap(
                        i32::from(rect.x),
                        i32::from(rect.right()),
                        i32::from(current.x),
                        i32::from(current.right()),
                    ),
                    rect.y == current.bottom()
                        && spans_overlap(rect.x, rect.right(), current.x, current.right()),
                ),
            };
            if primary < 0 {
                continue;
            }
            let score = primary + 4 * perpendicular - if touching { 1_000 } else { 0 };
            if best.is_none_or(|(current_score, _)| score < current_score) {
                best = Some((score, other));
            }
        }
        best.map(|(_, panel)| panel)
    }

    /// Exchanges two leaves. Their rectangles swap; the splits stay put.
    pub fn swap(&mut self, a: Panel, b: Panel) -> bool {
        let Some(path_a) = self.path_to(a) else {
            return false;
        };
        let Some(path_b) = self.path_to(b) else {
            return false;
        };
        let Some(node_a) = self.node_at(&path_a).cloned() else {
            return false;
        };
        let Some(node_b) = self.node_at(&path_b).cloned() else {
            return false;
        };
        self.set_at(&path_a, node_b);
        self.set_at(&path_b, node_a);
        true
    }

    fn set_at(&mut self, path: &[usize], node: Tiling) {
        let Some((step, rest)) = path.split_first() else {
            *self = node;
            return;
        };
        if let Tiling::Split { first, second, .. } = self {
            let child = if *step == 0 { first } else { second };
            child.set_at(rest, node);
        }
    }

    /// Compact textual form for session persistence, e.g.
    /// `rows(667;cols(500;cpu;ram);process)`.
    pub fn encode(&self) -> String {
        match self {
            Tiling::Empty => "empty".to_string(),
            Tiling::Leaf(panel) => panel.name().to_string(),
            Tiling::Split {
                split,
                ratio,
                first,
                second,
            } => format!(
                "{}({:03};{};{})",
                split.name(),
                (ratio * 1000.0).round() as u16,
                first.encode(),
                second.encode()
            ),
        }
    }

    /// Parses the form written by [`Tiling::encode`].
    pub fn decode(value: &str) -> Option<Self> {
        fn node(value: &str, at: &mut usize) -> Option<Tiling> {
            let bytes = value.as_bytes();
            while *at < bytes.len() && bytes[*at].is_ascii_whitespace() {
                *at += 1;
            }
            let start = *at;
            while *at < bytes.len() && (bytes[*at].is_ascii_alphanumeric() || bytes[*at] == b'_') {
                *at += 1;
            }
            let name = &value[start..*at];
            if bytes.get(*at) == Some(&b'(') {
                let split = Split::parse(name)?;
                *at += 1;
                let ratio_start = *at;
                while *at < bytes.len() && bytes[*at].is_ascii_digit() {
                    *at += 1;
                }
                let ratio: u16 = value[ratio_start..*at].parse().ok()?;
                if bytes.get(*at) != Some(&b';') {
                    return None;
                }
                *at += 1;
                let first = node(value, at)?;
                if bytes.get(*at) != Some(&b';') {
                    return None;
                }
                *at += 1;
                let second = node(value, at)?;
                if bytes.get(*at) != Some(&b')') {
                    return None;
                }
                *at += 1;
                let ratio = f32::from(ratio) / 1000.0;
                if !(MIN_RATIO..=MAX_RATIO).contains(&ratio) {
                    return None;
                }
                Some(Tiling::split(split, ratio, first, second))
            } else {
                match name {
                    "empty" => Some(Tiling::Empty),
                    other => Panel::parse(other).map(Tiling::Leaf),
                }
            }
        }

        let mut at = 0;
        let tree = node(value, &mut at)?;
        while at < value.len() && value.as_bytes()[at].is_ascii_whitespace() {
            at += 1;
        }
        if at == value.len() { Some(tree) } else { None }
    }
}

fn spans_overlap(a0: u16, a1: u16, b0: u16, b1: u16) -> bool {
    a0 < b1 && b0 < a1
}

fn gap(a0: i32, a1: i32, b0: i32, b1: i32) -> i32 {
    (a0 - b1).max(b0 - a1).max(0)
}

/// Splits `area` into the first and second child rectangles, keeping both
/// usable even when the terminal is smaller than the minimum panel size.
pub(crate) fn split_rects(split: Split, ratio: f32, area: Rect) -> (Rect, Rect) {
    let size = split.size(area);
    if size == 0 {
        return (Rect::default(), Rect::default());
    }
    let minimum = match split {
        Split::Columns => MIN_WIDTH,
        Split::Rows => MIN_HEIGHT,
    }
    .min(size)
    .max(1);
    let mut first = (f32::from(size) * ratio).round() as u16;
    first = if size >= minimum.saturating_mul(2) {
        first.clamp(minimum, size - minimum)
    } else {
        first.clamp(1, size.saturating_sub(1).max(1))
    };
    match split {
        Split::Columns => (
            Rect::new(area.x, area.y, first, area.height),
            Rect::new(area.x + first, area.y, area.width - first, area.height),
        ),
        Split::Rows => (
            Rect::new(area.x, area.y, area.width, first),
            Rect::new(area.x, area.y + first, area.width, area.height - first),
        ),
    }
}

fn modules_tree(modules: &[Panel], narrow: bool) -> Option<Tiling> {
    match modules.len() {
        0 => None,
        1 => Some(Tiling::Leaf(modules[0])),
        _ if narrow => Some(stack(modules)),
        2 => Some(Tiling::split(
            Split::Columns,
            0.5,
            Tiling::Leaf(modules[0]),
            Tiling::Leaf(modules[1]),
        )),
        3 => Some(Tiling::split(
            Split::Rows,
            2.0 / 3.0,
            Tiling::split(
                Split::Columns,
                0.5,
                Tiling::Leaf(modules[0]),
                Tiling::Leaf(modules[1]),
            ),
            Tiling::Leaf(modules[2]),
        )),
        4 => Some(Tiling::split(
            Split::Rows,
            0.5,
            Tiling::split(
                Split::Columns,
                0.5,
                Tiling::Leaf(modules[0]),
                Tiling::Leaf(modules[1]),
            ),
            Tiling::split(
                Split::Columns,
                0.5,
                Tiling::Leaf(modules[2]),
                Tiling::Leaf(modules[3]),
            ),
        )),
        _ => {
            // Five or more modules: split into two rows and fill each row
            // left to right, so no panel is dropped.
            let half = modules.len() / 2;
            Some(Tiling::split(
                Split::Rows,
                half as f32 / modules.len() as f32,
                row(&modules[..half]),
                row(&modules[half..]),
            ))
        }
    }
}

/// One horizontal row of panels, splitting left to right.
fn row(modules: &[Panel]) -> Tiling {
    if modules.len() == 1 {
        return Tiling::Leaf(modules[0]);
    }
    Tiling::split(
        Split::Columns,
        1.0 / modules.len() as f32,
        Tiling::Leaf(modules[0]),
        row(&modules[1..]),
    )
}

fn stack(modules: &[Panel]) -> Tiling {
    if modules.len() == 1 {
        return Tiling::Leaf(modules[0]);
    }
    let first = modules.len() / 2;
    Tiling::split(
        Split::Rows,
        first as f32 / modules.len() as f32,
        stack(&modules[..first]),
        stack(&modules[first..]),
    )
}

impl Panel {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Panel::Process => "process",
            Panel::Net => "net",
            Panel::Gpu => "gpu",
            Panel::Cpu => "cpu",
            Panel::Ram => "ram",
            Panel::Disk => "disk",
            Panel::Monitor => "monitor",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "process" => Some(Panel::Process),
            "net" => Some(Panel::Net),
            "gpu" => Some(Panel::Gpu),
            "cpu" => Some(Panel::Cpu),
            "ram" => Some(Panel::Ram),
            "disk" => Some(Panel::Disk),
            "monitor" => Some(Panel::Monitor),
            _ => None,
        }
    }
}

/// Kept private to this module so session data cannot encode a mode.
impl Mode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Mode::Detail => "detail",
            Mode::Graph => "graph",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "detail" => Some(Mode::Detail),
            "graph" => Some(Mode::Graph),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(rects: &[Rect; PANEL_COUNT], area: Rect) -> u32 {
        rects
            .iter()
            .filter(|rect| rect.width > 0 && rect.height > 0)
            .map(|rect| (rect.width as u32) * (rect.height as u32))
            .sum::<u32>()
            + (0..area.height as u32)
                .map(|y| {
                    (0..area.width as u32)
                        .filter(|x| {
                            !rects.iter().any(|rect| {
                                rect.width > 0
                                    && rect.height > 0
                                    && *x >= rect.x as u32
                                    && *x < rect.right() as u32
                                    && y >= rect.y as u32
                                    && y < rect.bottom() as u32
                            })
                        })
                        .count() as u32
                })
                .sum::<u32>()
    }

    #[test]
    fn default_layout_fills_the_body_without_gaps() {
        let area = Rect::new(0, 0, 120, 40);
        let panels = PanelSet::default();
        let tree = Tiling::default_for(&panels, false);
        let rects = tree.rects(area);
        assert_eq!(
            filled(&rects, area),
            (area.width as u32) * (area.height as u32)
        );
        let cpu = rects[Panel::Cpu.index()];
        let ram = rects[Panel::Ram.index()];
        let process = rects[Panel::Process.index()];
        assert_eq!(cpu.right(), ram.x);
        assert_eq!(cpu.y, ram.y);
        assert_eq!(cpu.bottom(), process.y);
        assert_eq!(process.width, area.width);
    }

    #[test]
    fn resize_changes_only_the_named_split() {
        let area = Rect::new(0, 0, 120, 40);
        let panels = PanelSet::default();
        let mut tree = Tiling::default_for(&panels, false);
        let before = tree.rects(area);
        assert!(tree.adjust_boundary(Panel::Cpu, Dir::Right, 5, area, None));
        let after = tree.rects(area);
        assert_eq!(
            after[Panel::Cpu.index()].width,
            before[Panel::Cpu.index()].width + 5
        );
        assert_eq!(
            after[Panel::Ram.index()].width,
            before[Panel::Ram.index()].width - 5
        );
        assert_eq!(
            after[Panel::Process.index()],
            before[Panel::Process.index()]
        );
        assert_eq!(
            filled(&after, area),
            (area.width as u32) * (area.height as u32)
        );
    }

    #[test]
    fn outer_edges_are_locked() {
        let area = Rect::new(0, 0, 120, 40);
        let panels = PanelSet::default();
        let tree = Tiling::default_for(&panels, false);
        assert!(!tree.has_boundary(Panel::Ram, Dir::Right, area));
        assert!(!tree.has_boundary(Panel::Cpu, Dir::Up, area));
        assert!(!tree.has_boundary(Panel::Process, Dir::Down, area));
    }

    #[test]
    fn swap_exchanges_two_leaves() {
        let area = Rect::new(0, 0, 120, 40);
        let panels = PanelSet::default();
        let mut tree = Tiling::default_for(&panels, false);
        let before = tree.rects(area);
        let cpu = before[Panel::Cpu.index()];
        let ram = before[Panel::Ram.index()];
        assert_eq!(
            tree.neighbor(Panel::Cpu, Dir::Right, area),
            Some(Panel::Ram)
        );
        assert!(tree.swap(Panel::Cpu, Panel::Ram));
        let after = tree.rects(area);
        assert_eq!(after[Panel::Cpu.index()], ram);
        assert_eq!(after[Panel::Ram.index()], cpu);
    }

    #[test]
    fn show_hide_reconciles_the_tree() {
        let area = Rect::new(0, 0, 120, 40);
        let mut panels = PanelSet::default();
        let mut tree = Tiling::default_for(&panels, false);
        panels.toggle(Panel::Gpu, Mode::Detail);
        tree = tree.reconcile_focused(&panels, false, area, None);
        assert_eq!(tree.panels().len(), 4);
        let rects = tree.rects(area);
        assert_eq!(
            filled(&rects, area),
            (area.width as u32) * (area.height as u32)
        );
        panels.toggle(Panel::Gpu, Mode::Detail);
        tree = tree.reconcile_focused(&panels, false, area, None);
        assert_eq!(tree.panels().len(), 3);
        assert!(!tree.contains(Panel::Gpu));
    }

    #[test]
    fn wide_layouts_alternate_instead_of_growing_one_row() {
        let area = Rect::new(0, 0, 120, 40);
        let mut set = PanelSet::empty();
        set.set(Panel::Process, Mode::Detail);
        let mut tree = Tiling::Empty.reconcile_focused(&set, false, area, Some(Panel::Process));

        set.set(Panel::Net, Mode::Detail);
        tree = tree.reconcile_focused(&set, false, area, Some(Panel::Process));
        // Root split on a wide screen is side by side.
        let rects = tree.rects(area);
        assert_eq!(rects[Panel::Net.index()].y, rects[Panel::Process.index()].y);

        // The next container alternates to stacked inside Net.
        set.set(Panel::Cpu, Mode::Detail);
        tree = tree.reconcile_focused(&set, false, area, Some(Panel::Net));
        let rects = tree.rects(area);
        let net = rects[Panel::Net.index()];
        let cpu = rects[Panel::Cpu.index()];
        assert_eq!(cpu.x, net.x);
        assert!(cpu.y == net.bottom() || net.y == cpu.bottom());

        // Then back to side by side.
        set.set(Panel::Ram, Mode::Detail);
        tree = tree.reconcile_focused(&set, false, area, Some(Panel::Cpu));
        let rects = tree.rects(area);
        let cpu = rects[Panel::Cpu.index()];
        let ram = rects[Panel::Ram.index()];
        assert_eq!(ram.y, cpu.y);
        assert!(ram.x == cpu.right() || cpu.x == ram.right());
    }

    #[test]
    fn new_containers_split_the_focused_panel() {
        let area = Rect::new(0, 0, 60, 40);
        let mut set = PanelSet::empty();
        set.set(Panel::Process, Mode::Detail);
        let tree = Tiling::Empty.reconcile_focused(&set, false, area, Some(Panel::Process));
        set.set(Panel::Net, Mode::Detail);
        let tree = tree.reconcile_focused(&set, false, area, Some(Panel::Process));
        // Process and Net are now tall columns side by side.
        let rects = tree.rects(area);
        let process = rects[Panel::Process.index()];
        let net = rects[Panel::Net.index()];
        assert_eq!(process.height, area.height);
        assert_eq!(net.height, area.height);
        assert_eq!(net.x, process.right());

        // Focusing the tall Net column makes the next box stack under it,
        // even though the Process column is just as large.
        set.set(Panel::Cpu, Mode::Detail);
        let tree = tree.reconcile_focused(&set, false, area, Some(Panel::Net));
        let rects = tree.rects(area);
        let net = rects[Panel::Net.index()];
        let cpu = rects[Panel::Cpu.index()];
        assert_eq!(cpu.x, net.x);
        assert!(cpu.y == net.bottom() || net.y == cpu.bottom());
        assert_eq!(rects[Panel::Process.index()], process);
    }

    #[test]
    fn new_containers_follow_the_major_axis() {
        let mut tall = PanelSet::empty();
        tall.set(Panel::Process, Mode::Detail);
        let area = Rect::new(0, 0, 30, 40);
        let tree = Tiling::Empty.reconcile_focused(&tall, false, area, None);
        tall.set(Panel::Net, Mode::Detail);
        let tree = tree.reconcile_focused(&tall, false, area, None);
        let rects = tree.rects(area);
        let net = rects[Panel::Net.index()];
        let process = rects[Panel::Process.index()];
        assert_eq!(net.x, process.x, "tall space should stack");
        assert!(
            net.y == process.bottom() || process.y == net.bottom(),
            "stacked panels should touch vertically"
        );

        let mut wide = PanelSet::empty();
        wide.set(Panel::Process, Mode::Detail);
        let area = Rect::new(0, 0, 120, 20);
        let tree = Tiling::Empty.reconcile_focused(&wide, false, area, None);
        wide.set(Panel::Net, Mode::Detail);
        let tree = tree.reconcile_focused(&wide, false, area, None);
        let rects = tree.rects(area);
        let net = rects[Panel::Net.index()];
        let process = rects[Panel::Process.index()];
        assert_eq!(net.y, process.y, "wide space should sit side by side");
        assert!(
            net.x == process.right() || process.x == net.right(),
            "side-by-side panels should touch horizontally"
        );
    }

    #[test]
    fn orientation_rotates_only_balanced_splits() {
        let area = Rect::new(0, 0, 100, 10);
        let mut balanced = Tiling::Split {
            split: Split::Columns,
            ratio: 0.5,
            first: Box::new(Tiling::Leaf(Panel::Cpu)),
            second: Box::new(Tiling::Leaf(Panel::Ram)),
        };
        assert!(balanced.rotate_focused(Panel::Cpu, area, 0.5));
        assert!(matches!(
            balanced,
            Tiling::Split {
                split: Split::Rows,
                ..
            }
        ));

        let mut lopsided = Tiling::Split {
            split: Split::Columns,
            ratio: 0.8,
            first: Box::new(Tiling::Leaf(Panel::Cpu)),
            second: Box::new(Tiling::Leaf(Panel::Ram)),
        };
        assert!(!lopsided.rotate_focused(Panel::Cpu, area, 0.5));
        // A single panel has no split to rotate.
        let mut single = Tiling::Leaf(Panel::Cpu);
        assert!(!single.rotate_focused(Panel::Cpu, area, 0.5));
    }

    #[test]
    fn encode_decode_round_trip() {
        let panels = PanelSet::default();
        let tree = Tiling::default_for(&panels, false);
        let encoded = tree.encode();
        let decoded = Tiling::decode(&encoded).expect("round trip decodes");
        // Ratios are stored with three decimals, so compare the geometry.
        assert_eq!(
            decoded.rects(Rect::new(0, 0, 120, 40)),
            tree.rects(Rect::new(0, 0, 120, 40))
        );
        assert!(encoded.starts_with("rows("));
        assert_eq!(Tiling::decode("rows(999;cpu;ram)"), None);
        assert_eq!(Tiling::decode("cols(500;cpu"), None);
    }
}
