//! Headless, deterministic demo recorder for kramatop and btop.
//!
//! Drives detached tmux sessions with real key actions, captures their ANSI
//! panes, rasterizes the cells with a Nerd Font onto a clean dark canvas,
//! draws an animated caption bar below the terminal and encodes MP4 + GIF
//! with ffmpeg. Nothing about the host terminal or desktop is recorded.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use image::{ImageBuffer, Rgb, RgbImage};

const CELL_W: usize = 10;
const CELL_H: usize = 20;
const FONT_PX: f32 = 16.0;
const PAD: usize = 28;
const CAPTION_GAP: usize = 18;
const CAPTION_H: usize = 82;
const FPS: f32 = 15.0;

const CANVAS_BG: Rgb<u8> = Rgb([8, 11, 26]);
const CAPTION_BG: Rgb<u8> = Rgb([13, 19, 40]);
const CAPTION_LINE: Rgb<u8> = Rgb([30, 43, 74]);
const ACCENT: Rgb<u8> = Rgb([136, 192, 208]);
const BADGE_TEXT: Rgb<u8> = Rgb([8, 11, 26]);
const CAPTION_TEXT: Rgb<u8> = Rgb([213, 227, 245]);
const DEFAULT_FG: Rgb<u8> = Rgb([165, 178, 200]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    ch: char,
    fg: Rgb<u8>,
    bg: Rgb<u8>,
    bold: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: DEFAULT_FG,
            bg: CANVAS_BG,
            bold: false,
        }
    }
}

type Grid = Vec<Vec<Cell>>;

#[derive(Clone, Copy, Debug)]
enum Action {
    Literal(&'static str),
    Key(&'static str),
    RightLiteral(&'static str),
    RightKey(&'static str),
}

#[derive(Clone, Copy, Debug)]
struct Step {
    duration: f32,
    badge: &'static str,
    caption: &'static str,
    actions: &'static [(f32, Action)],
}

const SOLO_TIMELINE: &[Step] = &[
    Step {
        duration: 3.0,
        badge: "",
        caption: "kramatop — animated terminal monitor",
        actions: &[],
    },
    Step {
        duration: 4.0,
        badge: "f",
        caption: "f · filter processes by name: kramademo",
        actions: &[
            (0.15, Action::Key("f")),
            (0.55, Action::Literal("k")),
            (0.67, Action::Literal("r")),
            (0.79, Action::Literal("a")),
            (0.91, Action::Literal("m")),
            (1.03, Action::Literal("a")),
            (1.15, Action::Literal("d")),
            (1.27, Action::Literal("e")),
            (1.39, Action::Literal("m")),
            (1.51, Action::Literal("o")),
            (1.95, Action::Key("Enter")),
        ],
    },
    Step {
        duration: 3.0,
        badge: "Space",
        caption: "Space · mark processes for comparison",
        actions: &[
            (0.15, Action::Key("Down")),
            (0.45, Action::Key("Space")),
            (0.85, Action::Key("Down")),
            (1.15, Action::Key("Space")),
        ],
    },
    Step {
        duration: 5.0,
        badge: "Enter",
        caption: "Enter · MONITOR: comparative graphs + compact sidebar",
        actions: &[(0.15, Action::Key("Enter"))],
    },
    Step {
        duration: 4.0,
        badge: "G",
        caption: "G · cycle graph style",
        actions: &[(0.20, Action::Literal("G"))],
    },
    Step {
        duration: 3.0,
        badge: "t",
        caption: "t · cycle palette",
        actions: &[(0.20, Action::Literal("t"))],
    },
    Step {
        duration: 3.0,
        badge: "- / +",
        caption: "- / + · refresh interval 100 ms – 5 s",
        actions: &[
            (0.20, Action::Literal("+")),
            (0.90, Action::Literal("+")),
            (1.70, Action::Literal("-")),
        ],
    },
    Step {
        duration: 3.0,
        badge: "m",
        caption: "m · menu: refresh & FPS",
        actions: &[
            (0.15, Action::Key("Escape")),
            (0.45, Action::Literal("m")),
            (1.10, Action::Key("Down")),
            (1.10, Action::Key("Down")),
            (1.70, Action::Key("Enter")),
        ],
    },
    Step {
        duration: 3.0,
        badge: "1–6",
        caption: "1–6 · toggle panels",
        actions: &[
            (0.15, Action::Key("Escape")),
            (0.50, Action::Literal("1")),
            (1.60, Action::Literal("1")),
        ],
    },
    Step {
        duration: 3.0,
        badge: "r",
        caption: "r · reset tiling",
        actions: &[(0.20, Action::Literal("r"))],
    },
    Step {
        duration: 4.0,
        badge: "",
        caption: "clean · empty · idle-friendly",
        actions: &[],
    },
];

const COMPARE_TIMELINE: &[Step] = &[
    Step {
        duration: 3.0,
        badge: "",
        caption: "kramatop (left) vs btop (right) — same named workload",
        actions: &[],
    },
    Step {
        duration: 5.0,
        badge: "100 ms",
        caption: "same 100 ms refresh · kramademo tasks",
        actions: &[],
    },
    Step {
        duration: 5.0,
        badge: "Enter",
        caption: "Enter · selected-process MONITOR vs btop detail",
        actions: &[
            (0.15, Action::Key("Enter")),
            (0.25, Action::RightKey("Down")),
            (0.40, Action::RightKey("Enter")),
        ],
    },
    Step {
        duration: 5.0,
        badge: "",
        caption: "shared comparative scale · compact sidebar",
        actions: &[],
    },
    Step {
        duration: 4.0,
        badge: "Esc / Enter",
        caption: "Esc / Enter · close details · G · cycle graph style",
        actions: &[
            (0.20, Action::Key("Escape")),
            (0.35, Action::RightKey("Enter")),
            (1.20, Action::Literal("G")),
        ],
    },
    Step {
        duration: 4.0,
        badge: "- / +",
        caption: "- / + · adjustable refresh on both",
        actions: &[
            (0.20, Action::Literal("+")),
            (0.20, Action::RightLiteral("+")),
            (1.20, Action::Literal("+")),
            (1.20, Action::RightLiteral("+")),
            (2.20, Action::Literal("-")),
            (2.20, Action::RightLiteral("-")),
        ],
    },
    Step {
        duration: 4.0,
        badge: "",
        caption: "kramatop — lightweight, animated, Linux-first",
        actions: &[],
    },
];

fn ansi_16(index: usize) -> Rgb<u8> {
    const COLORS: [Rgb<u8>; 16] = [
        Rgb([26, 27, 38]),
        Rgb([220, 84, 88]),
        Rgb([84, 194, 114]),
        Rgb([218, 168, 86]),
        Rgb([88, 140, 220]),
        Rgb([180, 120, 210]),
        Rgb([92, 196, 204]),
        Rgb([180, 190, 210]),
        Rgb([100, 108, 128]),
        Rgb([240, 110, 110]),
        Rgb([110, 220, 140]),
        Rgb([240, 200, 110]),
        Rgb([120, 170, 240]),
        Rgb([205, 145, 230]),
        Rgb([120, 225, 230]),
        Rgb([230, 235, 245]),
    ];
    COLORS[index % 16]
}

fn ansi_256(index: u16) -> Rgb<u8> {
    if index < 16 {
        return ansi_16(index as usize);
    }
    if index < 232 {
        let i = index - 16;
        let level = |v: u16| {
            if v == 0 {
                0
            } else {
                (55 + v * 40).min(255) as u8
            }
        };
        return Rgb([level(i / 36), level((i / 6) % 6), level(i % 6)]);
    }
    let v = (index - 232) as u8 * 10 + 8;
    Rgb([v, v, v])
}

/// Parses tmux `capture-pane -e` output into a fixed-width cell grid.
fn parse_ansi(text: &str, width: usize) -> Grid {
    let mut grid = vec![vec![Cell::default(); width]];
    let mut row = 0_usize;
    let mut col = 0_usize;
    let mut fg = DEFAULT_FG;
    let mut bg = CANVAS_BG;
    let mut bold = false;
    let mut chars = text.chars().peekable();

    let ensure_row = |grid: &mut Grid, row: usize| {
        while grid.len() <= row {
            grid.push(vec![Cell::default(); width]);
        }
    };

    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            let mut params = String::new();
            for next in chars.by_ref() {
                if next == 'm' {
                    break;
                }
                params.push(next);
            }
            let codes: Vec<u16> = params
                .split(';')
                .map(|part| part.parse::<u16>().unwrap_or(0))
                .collect();
            let mut i = 0;
            while i < codes.len() {
                let code = codes[i];
                match code {
                    0 => {
                        fg = DEFAULT_FG;
                        bg = CANVAS_BG;
                        bold = false;
                    }
                    1 => bold = true,
                    22 => bold = false,
                    30..=37 => fg = ansi_16((code - 30) as usize),
                    39 => fg = DEFAULT_FG,
                    40..=47 => bg = ansi_16((code - 40) as usize),
                    49 => bg = CANVAS_BG,
                    90..=97 => fg = ansi_16((code - 90 + 8) as usize),
                    100..=107 => bg = ansi_16((code - 100 + 8) as usize),
                    38 | 48 => {
                        let target = if code == 38 { &mut fg } else { &mut bg };
                        if let Some(mode) = codes.get(i + 1) {
                            match *mode {
                                5 => {
                                    if let Some(&index) = codes.get(i + 2) {
                                        *target = ansi_256(index);
                                    }
                                    i += 2;
                                }
                                2 => {
                                    if let (Some(&r), Some(&g), Some(&b)) =
                                        (codes.get(i + 2), codes.get(i + 3), codes.get(i + 4))
                                    {
                                        *target = Rgb([r as u8, g as u8, b as u8]);
                                    }
                                    i += 4;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            continue;
        }
        match ch {
            '\r' => col = 0,
            '\n' => {
                row += 1;
                col = 0;
                ensure_row(&mut grid, row);
            }
            _ => {
                ensure_row(&mut grid, row);
                let cells = unicode_width::UnicodeWidthChar::width(ch)
                    .unwrap_or(1)
                    .max(1);
                if col < width {
                    grid[row][col] = Cell { ch, fg, bg, bold };
                }
                for offset in 1..cells.min(width - col.min(width)) {
                    grid[row][col + offset] = Cell {
                        ch: ' ',
                        fg,
                        bg,
                        bold,
                    };
                }
                col += cells;
            }
        }
    }
    grid
}

fn tmux_output(args: &[&str]) -> String {
    let output = Command::new("tmux")
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("tmux {args:?}: {err}"));
    assert!(
        output.status.success(),
        "tmux {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn capture_pane(session: &str, pane: &str, cols: usize) -> Grid {
    let target = format!("{session}:{pane}");
    let text = tmux_output(&["capture-pane", "-p", "-e", "-t", &target]);
    parse_ansi(&text, cols)
}

fn pane_size(session: &str, pane: &str) -> (usize, usize) {
    let target = format!("{session}:{pane}");
    let out = tmux_output(&[
        "display-message",
        "-p",
        "-t",
        &target,
        "-F",
        "#{pane_width} #{pane_height}",
    ]);
    let mut parts = out.split_whitespace();
    let cols = parts.next().and_then(|v| v.parse().ok()).unwrap_or(80);
    let rows = parts.next().and_then(|v| v.parse().ok()).unwrap_or(24);
    (cols, rows)
}

fn capture_split(session: &str) -> Grid {
    let (lw, lh) = pane_size(session, "0.0");
    let (rw, rh) = pane_size(session, "0.1");
    let left = capture_pane(session, "0.0", lw);
    let right = capture_pane(session, "0.1", rw);
    let height = lh.max(rh).max(left.len()).max(right.len());
    let mut combined = vec![vec![Cell::default(); lw + 1 + rw]; height];
    for (row, line) in combined.iter_mut().enumerate().take(height) {
        for (col, slot) in line.iter_mut().enumerate().take(lw) {
            if let Some(cell) = left.get(row).and_then(|row| row.get(col)) {
                *slot = *cell;
            }
        }
        line[lw] = Cell {
            ch: '│',
            fg: Rgb([52, 68, 104]),
            bg: CANVAS_BG,
            bold: false,
        };
        for (col, slot) in line[lw + 1..].iter_mut().enumerate().take(rw) {
            if let Some(cell) = right.get(row).and_then(|row| row.get(col)) {
                *slot = *cell;
            }
        }
    }
    combined
}

fn send_key(session: &str, target: &str, action: Action) {
    let (target, action) = match action {
        Action::RightLiteral(text) => (format!("{session}:0.1"), Action::Literal(text)),
        Action::RightKey(name) => (format!("{session}:0.1"), Action::Key(name)),
        other => (target.to_string(), other),
    };
    let mut cmd = Command::new("tmux");
    cmd.arg("send-keys").arg("-t").arg(&target);
    match action {
        Action::Literal(text) => {
            cmd.arg("-l").arg(text);
        }
        Action::Key(name) => {
            cmd.arg(name);
        }
        _ => unreachable!(),
    }
    let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).status();
}

struct Fonts {
    primary: FontArc,
}

impl Fonts {
    fn for_char(&self, _ch: char) -> &FontArc {
        &self.primary
    }
}

fn load_fonts() -> Fonts {
    let path = "/home/angsudo/.local/share/fonts/CaskaydiaCoveNerdFontMono-Regular.ttf";
    Fonts {
        primary: FontArc::try_from_vec(fs::read(path).unwrap_or_default())
            .unwrap_or_else(|_| panic!("cannot load font {path}")),
    }
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    fonts: Fonts,
}

impl Canvas {
    fn new(width: usize, height: usize, fonts: Fonts) -> Self {
        let mut pixels = vec![0_u8; width * height * 3];
        for [r, g, b] in pixels.as_chunks_mut::<3>().0 {
            *r = CANVAS_BG.0[0];
            *g = CANVAS_BG.0[1];
            *b = CANVAS_BG.0[2];
        }
        Self {
            width,
            height,
            pixels,
            fonts,
        }
    }

    fn blend(&mut self, x: usize, y: usize, color: Rgb<u8>, alpha: f32) {
        if x >= self.width || y >= self.height || alpha <= 0.0 {
            return;
        }
        let index = (y * self.width + x) * 3;
        let a = alpha.clamp(0.0, 1.0);
        for channel in 0..3 {
            let old = self.pixels[index + channel] as f32;
            let new = color.0[channel] as f32;
            self.pixels[index + channel] = (old * (1.0 - a) + new * a).round() as u8;
        }
    }

    fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Rgb<u8>) {
        for py in y..(y + h).min(self.height) {
            for px in x..(x + w).min(self.width) {
                self.blend(px, py, color, 1.0);
            }
        }
    }

    fn draw_char(&mut self, x: f32, y: f32, ch: char, color: Rgb<u8>, alpha: f32) {
        let font = self.fonts.for_char(ch).clone();
        let scale = PxScale::from(FONT_PX);
        let id = font.glyph_id(ch);
        let scaled = font.as_scaled(scale);
        let baseline = y + (CELL_H as f32 + scaled.ascent() - scaled.descent()) * 0.5;
        let glyph = id.with_scale_and_position(scale, point(x, baseline));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, coverage| {
                let px = bounds.min.x as usize + gx as usize;
                let py = bounds.min.y as usize + gy as usize;
                self.blend(px, py, color, coverage * alpha);
            });
        }
    }

    fn draw_text(&mut self, x: usize, y: usize, text: &str, color: Rgb<u8>, alpha: f32) {
        let scale = PxScale::from(FONT_PX);
        let mut cursor = x as f32;
        for ch in text.chars() {
            let font = self.fonts.for_char(ch);
            let advance = font.as_scaled(scale).h_advance(font.glyph_id(ch));
            self.draw_char(cursor, y as f32, ch, color, alpha);
            cursor += advance.max(CELL_W as f32 * 0.55);
        }
    }
}

fn render_frame(
    grid: &Grid,
    badge: &str,
    caption: &str,
    step_elapsed: f32,
    fonts: &Fonts,
) -> RgbImage {
    let cols = grid.iter().map(|row| row.len()).max().unwrap_or(1);
    let rows = grid.len();
    let term_w = cols * CELL_W;
    let term_h = rows * CELL_H;
    let width = term_w + PAD * 2;
    let height = term_h + PAD * 2 + CAPTION_GAP + CAPTION_H;
    let mut canvas = Canvas::new(
        width,
        height,
        Fonts {
            primary: fonts.primary.clone(),
        },
    );

    for (row, cells) in grid.iter().enumerate() {
        for (col, cell) in cells.iter().enumerate() {
            let x = PAD + col * CELL_W;
            let y = PAD + row * CELL_H;
            if cell.bg != CANVAS_BG {
                canvas.fill_rect(x, y, CELL_W, CELL_H, cell.bg);
            }
            if cell.ch != ' ' {
                let font = canvas.fonts.for_char(cell.ch);
                let advance = font
                    .as_scaled(PxScale::from(FONT_PX))
                    .h_advance(font.glyph_id(cell.ch));
                let offset = ((CELL_W as f32 - advance) * 0.5).max(0.0);
                canvas.draw_char((x as f32) + offset, y as f32, cell.ch, cell.fg, 1.0);
            }
        }
    }

    let cap_y = PAD + term_h + CAPTION_GAP;
    canvas.fill_rect(PAD, cap_y, term_w, CAPTION_H, CAPTION_BG);
    canvas.fill_rect(PAD, cap_y, term_w, 1, CAPTION_LINE);
    let fade = (step_elapsed / 0.25).clamp(0.0, 1.0);

    let mut text_x = PAD + 18;
    if !badge.is_empty() {
        let badge_w = badge.chars().count() * 10 + 20;
        canvas.fill_rect(text_x, cap_y + 18, badge_w, 28, ACCENT);
        canvas.draw_text(text_x + 10, cap_y + 18, badge, BADGE_TEXT, fade);
        text_x += badge_w + 18;
    }
    let reveal = (step_elapsed * 34.0) as usize;
    let shown: String = caption.chars().take(reveal).collect();
    canvas.draw_text(text_x, cap_y + 18, &shown, CAPTION_TEXT, fade);

    // Thin progress rule along the bottom of the caption bar.
    canvas.fill_rect(PAD, cap_y + CAPTION_H - 3, term_w, 2, CAPTION_LINE);

    ImageBuffer::from_raw(canvas.width as u32, canvas.height as u32, canvas.pixels)
        .expect("canvas buffer size")
}

fn run_timeline(
    session: &str,
    target: &str,
    timeline: &[Step],
    frames_dir: &Path,
    preview_times: Option<&[f32]>,
    fonts: &Fonts,
) -> PathBuf {
    fs::create_dir_all(frames_dir).expect("create frames directory");
    let mut frame = 0_usize;
    let mut timestamps: Vec<f32> = Vec::new();
    let frame_period = Duration::from_secs_f32(1.0 / FPS);
    let mut preview = preview_times.unwrap_or(&[]).to_vec();
    preview.sort_by(|a, b| a.total_cmp(b));
    let mut total_elapsed = 0.0_f32;
    let mut fired = vec![false; timeline.iter().map(|s| s.actions.len()).max().unwrap_or(0)];

    for step in timeline {
        let step_start = Instant::now();
        fired.fill(false);
        loop {
            let elapsed = step_start.elapsed().as_secs_f32();
            for (index, (at, action)) in step.actions.iter().enumerate() {
                if !fired[index] && elapsed >= *at {
                    send_key(session, target, *action);
                    fired[index] = true;
                }
            }
            if elapsed >= step.duration {
                break;
            }
            let capture = if session == "demo-compare" {
                capture_split(session)
            } else {
                let (cols, _) = pane_size(session, "0.0");
                capture_pane(session, "0.0", cols)
            };
            let image = render_frame(&capture, step.badge, step.caption, elapsed, fonts);
            frame += 1;
            let stamp = total_elapsed + elapsed;
            if preview.first().is_some_and(|t| stamp >= *t) {
                preview.remove(0);
                let name = frames_dir.join(format!("preview_{:05.2}s.png", stamp));
                image.save(&name).expect("save preview frame");
                println!("preview: {}", name.display());
            }
            if preview_times.is_none() {
                image
                    .save(frames_dir.join(format!("frame_{frame:05}.png")))
                    .expect("save frame");
                timestamps.push(stamp);
            }
            let sleep = frame_period.saturating_sub(step_start.elapsed());
            if !sleep.is_zero() {
                std::thread::sleep(sleep);
            }
        }
        total_elapsed += step.duration;
    }
    if preview_times.is_some() {
        return frames_dir.to_path_buf();
    }
    resample(frames_dir, &timestamps, total_elapsed)
}

/// Captures may take longer than the target frame period on large split
/// screens. Resample by real timestamp so the encoded video always runs at
/// the exact timeline duration with keys and captions in sync.
fn resample(frames_dir: &Path, timestamps: &[f32], total: f32) -> PathBuf {
    let out = frames_dir.join("timed");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).expect("create timed frames directory");
    assert!(!timestamps.is_empty(), "no frames captured");
    let count = (total * FPS).ceil() as usize;
    let mut source = 0_usize;
    for index in 0..count {
        let t = index as f32 / FPS;
        while source + 1 < timestamps.len() && timestamps[source + 1] <= t {
            source += 1;
        }
        fs::copy(
            frames_dir.join(format!("frame_{:05}.png", source + 1)),
            out.join(format!("frame_{:05}.png", index + 1)),
        )
        .expect("copy timed frame");
    }
    out
}

fn encode(frames_dir: &Path, out: &Path, prefix: &str, name: &str) {
    let input = frames_dir.join(format!("{prefix}_%05d.png"));
    let input = input.to_string_lossy();
    let mp4 = out.join(format!("{name}.mp4"));
    let gif = out.join(format!("{name}.gif"));
    let palette = frames_dir.join("palette.png");

    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-framerate",
            "15",
            "-i",
            &input,
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-r",
            "30",
            mp4.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg mp4");
    assert!(status.success(), "mp4 encode failed");

    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-framerate",
            "15",
            "-i",
            &input,
            "-vf",
            "fps=10,scale='min(1200,iw)':-1:flags=lanczos,palettegen=stats_mode=diff",
            palette.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg palettegen");
    assert!(status.success(), "palettegen failed");

    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-framerate",
            "15",
            "-i",
            &input,
            "-i",
            palette.to_str().unwrap(),
            "-lavfi",
            "fps=10,scale='min(1200,iw)':-1:flags=lanczos[x];[x][1:v]paletteuse=dither=bayer",
            gif.to_str().unwrap(),
        ])
        .status()
        .expect("run ffmpeg gif");
    assert!(status.success(), "gif encode failed");
    println!("wrote {} and {}", mp4.display(), gif.display());
}

static LOAD_CHILD: Mutex<Option<Child>> = Mutex::new(None);

fn kill_load(pidfile: &Path) {
    if let Ok(text) = fs::read_to_string(pidfile) {
        for line in text.lines() {
            if let Ok(pid) = line.trim().parse::<i32>() {
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
            }
        }
    }
    if let Some(mut child) = LOAD_CHILD.lock().unwrap().take() {
        let _ = child.wait();
    }
    let _ = fs::remove_file(pidfile);
}

fn start_load(out: &Path, name: &str, seconds: u64) -> PathBuf {
    let exe = env::current_exe().expect("current executable");
    let load_bin = exe.with_file_name("demo-load");
    let pidfile = out.join(format!("{name}.load.pid"));
    let child = Command::new(load_bin)
        .arg("--seconds")
        .arg(seconds.to_string())
        .arg("--pidfile")
        .arg(&pidfile)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn demo-load");
    *LOAD_CHILD.lock().unwrap() = Some(child);
    pidfile
}

fn kramatop_bin() -> PathBuf {
    if let Ok(path) = env::var("KRAMATOP_BIN") {
        return PathBuf::from(path);
    }
    PathBuf::from("target/release/kramatop")
}

fn stop_session(session: &str) {
    let _ = Command::new("tmux")
        .args(["kill-session", "-t", session])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn start_solo(kramatop: &Path) {
    stop_session("demo-solo");
    let cmd = format!("{} --no-session --interval 100", kramatop.display());
    let status = Command::new("tmux")
        .args([
            "new-session",
            "-d",
            "-s",
            "demo-solo",
            "-x",
            "120",
            "-y",
            "40",
            &cmd,
        ])
        .status()
        .expect("start solo tmux session");
    assert!(status.success());
    // Warm up history before frame 0 so the graphs are already populated.
    std::thread::sleep(Duration::from_secs(3));
}

fn start_compare(kramatop: &Path) {
    stop_session("demo-compare");
    let cmd = format!("{} --no-session --interval 100", kramatop.display());
    let status = Command::new("tmux")
        .args([
            "new-session",
            "-d",
            "-s",
            "demo-compare",
            "-x",
            "202",
            "-y",
            "44",
            &cmd,
        ])
        .status()
        .expect("start compare tmux session");
    assert!(status.success());
    let status = Command::new("tmux")
        .args([
            "split-window",
            "-h",
            "-t",
            "demo-compare:0",
            "btop -u 100 --force-utf -f kramademo",
        ])
        .status()
        .expect("split compare tmux window");
    assert!(status.success());
    // Put the same initial filter on kramatop that btop starts with.
    send_key("demo-compare", "demo-compare:0.0", Action::Key("f"));
    for ch in "kramademo".chars() {
        send_key(
            "demo-compare",
            "demo-compare:0.0",
            Action::Literal(Box::leak(ch.to_string().into_boxed_str())),
        );
    }
    send_key("demo-compare", "demo-compare:0.0", Action::Key("Enter"));
    std::thread::sleep(Duration::from_secs(3));
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mode = args
        .windows(2)
        .find(|w| w[0] == "--mode")
        .map(|w| w[1].as_str())
        .unwrap_or("both");
    let out = args
        .windows(2)
        .find(|w| w[0] == "--out")
        .map(|w| PathBuf::from(&w[1]))
        .unwrap_or_else(|| PathBuf::from("assets/demo"));
    fs::create_dir_all(&out).expect("create output directory");
    let preview = mode == "preview";
    let frames_root = PathBuf::from("/tmp/opencode/kramatop-demo-frames");
    let _ = fs::remove_dir_all(&frames_root);
    let fonts = load_fonts();
    let kramatop = kramatop_bin();
    assert!(kramatop.exists(), "build {} first", kramatop.display());

    // Each section gets a fresh workload so encoding time in an earlier
    // section can never outlive the named comparison processes.
    let with_load = |name: &str, seconds: u64, run: &dyn Fn()| {
        let pidfile = start_load(&out, name, seconds);
        run();
        kill_load(&pidfile);
    };

    if matches!(mode, "solo" | "both" | "preview") {
        let seconds: u64 = SOLO_TIMELINE.iter().map(|s| s.duration).sum::<f32>().ceil() as u64 + 15;
        with_load("solo", seconds, &|| {
            start_solo(&kramatop);
            let frames = frames_root.join("solo");
            let timed = run_timeline(
                "demo-solo",
                "demo-solo:0.0",
                SOLO_TIMELINE,
                &frames,
                if preview {
                    Some(&[0.5, 5.5, 12.0, 14.0, 26.0])
                } else {
                    None
                },
                &fonts,
            );
            stop_session("demo-solo");
            if !preview {
                encode(&timed, &out, "frame", "kramatop-demo");
            }
        });
    }
    if matches!(mode, "compare" | "both" | "preview") {
        let seconds: u64 = COMPARE_TIMELINE
            .iter()
            .map(|s| s.duration)
            .sum::<f32>()
            .ceil() as u64
            + 15;
        with_load("compare", seconds, &|| {
            start_compare(&kramatop);
            let frames = frames_root.join("compare");
            let timed = run_timeline(
                "demo-compare",
                "demo-compare:0.0",
                COMPARE_TIMELINE,
                &frames,
                if preview {
                    Some(&[2.0, 9.5, 12.0])
                } else {
                    None
                },
                &fonts,
            );
            stop_session("demo-compare");
            if !preview {
                encode(&timed, &out, "frame", "kramatop-vs-btop");
            }
        });
    }

    stop_session("demo-solo");
    stop_session("demo-compare");
}
