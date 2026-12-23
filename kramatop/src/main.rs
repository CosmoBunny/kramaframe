//! kramatop - a lightweight terminal system monitor.

mod animator;
mod app;
mod bars;
mod config;
mod fmt;
mod history;
mod layout;
mod metrics;
mod profile;
mod theme;
mod ui;

use std::io::{BufWriter, Stdout, Write as _};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::Parser;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::Rect;

use crate::app::App;
use crate::config::{Config, SessionStore, default_session_path};
use crate::metrics::default_backend;
use crate::profile::Section;

/// Buffered terminal output: frames are many small writes, flushed once.
type Term = Terminal<CrosstermBackend<BufWriter<Stdout>>>;

/// A lightweight terminal system monitor.
#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    /// Sampling interval in milliseconds.
    #[arg(long, value_name = "MS")]
    interval: Option<u64>,
    /// Disable fade/resize animations.
    #[arg(long)]
    no_animation: bool,
    /// Palette index (see --help).
    #[arg(long, value_name = "N")]
    theme: Option<usize>,
    /// Config/session file (default: ~/.config/kramatop/config.toml).
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Do not load or save the session layout.
    #[arg(long)]
    no_session: bool,
    /// Ignore the saved session for this run and start from the default tiling.
    #[arg(long)]
    reset_layout: bool,
    /// Maximum redraws per second (default 30; lower uses less CPU).
    #[arg(long, value_name = "N")]
    fps: Option<u32>,
    /// Print per-section CPU timings when the monitor exits.
    #[arg(long)]
    profile: bool,
}

impl Cli {
    fn into_config(self) -> Config {
        let mut config = Config::default();
        if let Some(interval) = self.interval {
            config.interval = Duration::from_millis(interval.max(50));
        }
        config.animations = !self.no_animation;
        if let Some(theme) = self.theme {
            config.theme_index = theme;
        }
        if let Some(fps) = self.fps {
            config.frame_rate = fps.clamp(1, 240);
        }
        config.profile = self.profile;
        config
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let session_path = cli.config.clone().or_else(default_session_path);
    let store = SessionStore::new(if cli.no_session { None } else { session_path });
    let reset_layout = cli.reset_layout;
    let mut app = App::new(default_backend(), cli.into_config());
    if !reset_layout && let Some(session) = store.load() {
        app.restore_session(session);
    }

    enable_raw_mode()?;
    // Buffer the escape sequences so a frame costs one write, not hundreds.
    let mut stdout = BufWriter::new(std::io::stdout());
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;

    let result = run(&mut terminal, app, &store);

    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.backend_mut().flush()?;
    disable_raw_mode()?;
    ratatui::restore();

    // The report is printed on the normal screen, after the alternate one.
    if let Some(report) = result? {
        println!("{report}");
    }
    Ok(())
}

/// Minimum gap between session writes while the layout keeps changing.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

fn run(
    terminal: &mut Term,
    mut app: App,
    store: &SessionStore,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let size = terminal.size()?;
    app.resize(Rect::new(0, 0, size.width, size.height));
    let mut last = Instant::now();
    let mut last_save = Instant::now();
    let mut last_signature = None;

    while !app.quit() {
        // The menu can change the frame rate at runtime.
        let tick_rate = app.frame_period();
        // Cheap fingerprint first; the hybrid check below decides whether to
        // actually paint this iteration.
        let timer = Instant::now();
        let signature = app.frame_signature();
        app.record_profile(Section::Signature, timer.elapsed());

        // Hybrid rendering: redraw when something visible changed, or on
        // every loop while an animation is still running so no animation
        // frame is skipped by the signature quantization.
        if last_signature != Some(signature) || app.is_animating() {
            // Same steps as `Terminal::draw`, split so widget rendering and
            // the framebuffer write are timed separately.
            terminal.autoresize()?;
            let timer = Instant::now();
            {
                let mut frame = terminal.get_frame();
                ui::render(&mut frame, &app);
            }
            app.record_profile(Section::Render, timer.elapsed());

            let timer = Instant::now();
            terminal.flush()?;
            terminal.hide_cursor()?;
            terminal.swap_buffers();
            terminal.backend_mut().flush()?;
            app.record_profile(Section::Flush, timer.elapsed());
            last_signature = Some(signature);
        }

        // Wait for input for whatever remains of the tick, then drain the
        // queue so bursts of events are handled in one pass. With no
        // animation running there is nothing to draw until the next sample,
        // so sleep all the way to it instead of waking 60 times a second.
        let timeout = app.poll_timeout(last.elapsed(), tick_rate);
        let timer = Instant::now();
        let had_event = event::poll(timeout)?;
        app.record_profile(Section::Wait, timer.elapsed());

        let timer = Instant::now();
        let mut redraw = false;
        if had_event {
            redraw |= handle_event(&mut app, event::read()?);
            while event::poll(Duration::ZERO)? {
                redraw |= handle_event(&mut app, event::read()?);
            }
        }
        app.record_profile(Section::Input, timer.elapsed());
        if redraw {
            // Input or resize: force the next frame to be drawn.
            last_signature = None;
        }

        if last.elapsed() >= tick_rate {
            let dt = last.elapsed();
            app.tick(dt);
            last = Instant::now();
        }

        // Debounced session save: at most a few writes per second while a
        // resize drag is running, and one final save on exit.
        if app.take_session_dirty() && last_save.elapsed() >= SAVE_DEBOUNCE {
            store.save(&app.session());
            last_save = Instant::now();
        }
    }
    store.save(&app.session());

    let context = format!(
        "{}x{}, {} ms interval, {} fps, animations {}",
        size.width,
        size.height,
        app.interval().as_millis(),
        (1.0 / app.frame_period().as_secs_f64()).round() as u32,
        if app.animations() { "on" } else { "off" }
    );
    Ok(app.profile_report(&context, started.elapsed()))
}

/// Applies one terminal event and reports whether it may change the screen.
fn handle_event(app: &mut App, event: Event) -> bool {
    match event {
        Event::Key(key) => {
            if key.kind == KeyEventKind::Press {
                app.handle_key_event(key);
                true
            } else {
                false
            }
        }
        Event::Resize(width, height) => {
            app.resize(Rect::new(0, 0, width, height));
            true
        }
        Event::Mouse(mouse) => {
            app.handle_mouse(mouse);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_flows_into_config() {
        let cli = Cli::try_parse_from([
            "kramatop",
            "--interval",
            "250",
            "--fps",
            "30",
            "--no-animation",
            "--theme",
            "2",
            "--profile",
        ])
        .unwrap();
        let config = cli.into_config();
        assert_eq!(config.interval, Duration::from_millis(250));
        assert_eq!(config.frame_rate, 30);
        assert!(!config.animations);
        assert_eq!(config.theme_index, 2);
        assert!(config.profile);
    }
}
