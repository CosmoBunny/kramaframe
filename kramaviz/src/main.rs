//! kramaviz - terminal audio spectrum visualizer driven by spring physics.

mod app;
mod audio;
mod config;
mod physics;
#[cfg(target_os = "linux")]
mod pulse;
mod status;
mod theme;
mod ui;

use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crossterm::event;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::Terminal;

use crate::app::App;
use crate::audio::{AudioCapture, InputSource};
use crate::config::{ANALYSIS_RATE_MS, NUM_BANDS, TICK_RATE_MS};

type Term = Terminal<CrosstermBackend<Stdout>>;

/// Minimal command line surface: `--list`, an optional device index and the
/// input source choice (`--system` / `--mic`, auto by default).
struct Cli {
    list: bool,
    help: bool,
    device_index: Option<usize>,
    source: InputSource,
    /// Explicit source/device name (`--source NAME`); wins over everything.
    source_name: Option<String>,
    /// Optional frame rate override (`--fps N`); lower costs less CPU.
    fps: Option<u32>,
}

impl Cli {
    fn parse() -> Self {
        Self::parse_from(std::env::args().skip(1))
    }

    fn parse_from<I: IntoIterator<Item = String>>(args: I) -> Self {
        let args: Vec<String> = args.into_iter().collect();
        let list = args.iter().any(|arg| arg == "--list");
        let help = args.iter().any(|arg| arg == "--help" || arg == "-h");
        let device_index = args.iter().find_map(|arg| arg.parse::<usize>().ok());
        let source = if args.iter().any(|arg| arg == "--mic") {
            InputSource::Microphone
        } else if args.iter().any(|arg| arg == "--system" || arg == "--monitor") {
            InputSource::System
        } else {
            InputSource::Auto
        };
        let fps = args
            .iter()
            .position(|arg| arg == "--fps")
            .and_then(|index| args.get(index + 1))
            .and_then(|value| value.parse().ok());
        let source_name = args
            .iter()
            .position(|arg| arg == "--source")
            .and_then(|index| args.get(index + 1))
            .cloned();
        Self {
            list,
            help,
            device_index,
            source,
            source_name,
            fps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        Cli::parse_from(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn source_name_is_parsed() {
        let parsed = cli(&["--source", "My Source", "--mic", "3"]);
        assert_eq!(parsed.source_name.as_deref(), Some("My Source"));
        // The other selectors are kept; `open` gives --source priority.
        assert_eq!(parsed.source, InputSource::Microphone);
        assert_eq!(parsed.device_index, Some(3));
    }

    #[test]
    fn presets_and_index_still_parse_without_source() {
        assert_eq!(cli(&["--system"]).source, InputSource::System);
        assert_eq!(cli(&["--mic"]).source, InputSource::Microphone);
        assert_eq!(cli(&[]).source, InputSource::Auto);
        assert_eq!(cli(&["7"]).device_index, Some(7));
        assert_eq!(cli(&["--fps", "30"]).fps, Some(30));
        assert!(cli(&["--list"]).list);
    }
}

const USAGE: &str = "\
kramaviz - terminal audio spectrum visualizer with spring/gravity physics

Usage: kramaviz [OPTIONS] [DEVICE_INDEX]

Options:
  --source NAME    Capture a specific source/device by name (see --list)
  --list           List input devices (and PulseAudio sources) and exit
  --system         Force system audio / monitor source
  --mic            Force the default microphone
  --fps N          Target frame rate (default 60; lower uses less CPU)
  -h, --help       Show this help

Keys:
  q                Quit
  s                Toggle the status panel
  t                Cycle the color theme
  Up / Down        Spring gravity (stiffness)
  Left / Right     Spring damping
";

/// Owns the terminal mode and restores it on every exit path, including errors.
struct TerminalGuard {
    terminal: Term,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;

        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err);
        }

        let terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => terminal,
            Err(err) => {
                let _ = execute!(io::stdout(), LeaveAlternateScreen);
                let _ = disable_raw_mode();
                return Err(err);
            }
        };

        Ok(Self { terminal })
    }

    fn terminal(&mut self) -> &mut Term {
        &mut self.terminal
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        let _ = disable_raw_mode();
        ratatui::restore();
    }
}

/// The running visualizer: capture, application state and the frame loop.
struct Session {
    capture: AudioCapture,
    app: App,
}

impl Session {
    fn open(
        device_index: Option<usize>,
        source: InputSource,
        source_name: Option<&str>,
    ) -> Result<Self, String> {
        let capture = AudioCapture::open(device_index, source, source_name)?;
        let app = App::new(capture.device_name().to_string());
        Ok(Self { capture, app })
    }

    fn run(&mut self, terminal: &mut Term, tick_rate: Duration) -> io::Result<()> {
        let mut last_tick = Instant::now();
        let mut last_analysis = Instant::now();
        let mut last_signature = None;
        let analysis_interval = Duration::from_millis(ANALYSIS_RATE_MS);
        let mut levels_l = [0.0f32; NUM_BANDS];
        let mut levels_r = [0.0f32; NUM_BANDS];

        while !self.app.quit() {
            // Only redraw when something visible changed; idle frames are free.
            let signature = self.app.frame_signature();
            if last_signature != Some(signature) {
                self.draw(terminal)?;
                last_signature = Some(signature);
            }

            let timeout = tick_rate
                .checked_sub(last_tick.elapsed())
                .unwrap_or(Duration::ZERO);
            if self.poll_events(timeout)? {
                // Input or resize: force the next frame to be drawn.
                last_signature = None;
            }

            if last_tick.elapsed() >= tick_rate {
                let dt = last_tick.elapsed().as_secs_f32();
                // The FFT runs at a lower rate than the physics/render loop.
                if last_analysis.elapsed() >= analysis_interval {
                    (levels_l, levels_r) = self.capture.analyze();
                    last_analysis = Instant::now();
                }
                self.app.tick(&levels_l, &levels_r, dt);
                last_tick = Instant::now();
            }
        }

        Ok(())
    }

    fn draw(&self, terminal: &mut Term) -> io::Result<()> {
        terminal.draw(|frame| {
            ui::render(frame, &self.app);
            if self.app.show_status() {
                let area = frame.area();
                status::render(frame, &self.app, area);
            }
        })?;
        Ok(())
    }

    /// Returns true when an event was consumed, so the frame should be redrawn.
    fn poll_events(&mut self, timeout: Duration) -> io::Result<bool> {
        if !event::poll(timeout)? {
            return Ok(false);
        }
        if let event::Event::Key(key) = event::read()? {
            if key.kind == event::KeyEventKind::Press {
                self.app.handle_key(key.code);
            }
        }
        Ok(true)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    if cli.help {
        print!("{USAGE}");
        return Ok(());
    }

    if cli.list {
        println!("Available Input Devices:");
        for device in audio::list_input_devices() {
            println!("{device}");
        }

        let sources = audio::list_pulse_sources();
        if !sources.is_empty() {
            println!("\nPulseAudio sources (use with --source NAME):");
            for source in sources {
                println!("{source}");
            }
        }
        return Ok(());
    }

    let tick_rate = match cli.fps {
        Some(fps) => Duration::from_micros(1_000_000 / fps.max(1) as u64),
        None => Duration::from_millis(TICK_RATE_MS),
    };

    let mut session = Session::open(cli.device_index, cli.source, cli.source_name.as_deref())?;
    let mut guard = TerminalGuard::enter()?;
    session.run(guard.terminal(), tick_rate)?;

    Ok(())
}
