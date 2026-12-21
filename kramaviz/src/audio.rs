//! Microphone/system capture, FFT analysis and band extraction.

use std::sync::Arc;

#[cfg(unix)]
use std::ffi::{c_char, c_int};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, Stream, StreamConfig};
use ringbuf::{Consumer, HeapRb, Producer};
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

use crate::config::{FFT_SIZE, NUM_BANDS};

/// Capacity of each lock-free sample ring buffer.
const RING_CAPACITY: usize = 8192;

/// Which input the visualizer should capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputSource {
    /// System audio when available, otherwise the default microphone.
    #[default]
    Auto,
    /// System audio / monitor source; error when none is available.
    System,
    /// The default microphone or line input.
    Microphone,
}

impl InputSource {
    fn wants_system(self) -> bool {
        matches!(self, Self::Auto | Self::System)
    }
}

/// Lists the available input devices, formatted for `--list`.
pub fn list_input_devices() -> Vec<String> {
    // Enumerating ALSA devices makes the ALSA/JACK C libraries print a wall of
    // warnings; keep them off the user's terminal for this cosmetic listing.
    let _quiet = QuietStderr::new();
    let host = cpal::default_host();
    match host.input_devices() {
        Ok(devices) => devices
            .enumerate()
            .map(|(i, device)| {
                format!(
                    "{}: {}",
                    i,
                    device.name().unwrap_or_else(|_| "Unknown".into())
                )
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Keeps the capture backend alive; dropping it stops recording. The payloads
/// are intentionally never read - they exist only so their `Drop` runs.
#[allow(dead_code)]
enum CaptureSource {
    /// Direct PulseAudio client - avoids the ALSA plugin chain.
    #[cfg(target_os = "linux")]
    Pulse(crate::pulse::PulseSource),
    Cpal(Stream),
}

/// Owns the live input stream and the buffers used for spectrum analysis.
pub struct AudioCapture {
    /// Kept alive for as long as capture is needed: dropping it stops the stream.
    _source: CaptureSource,
    cons_l: Consumer<f32, Arc<HeapRb<f32>>>,
    cons_r: Consumer<f32, Arc<HeapRb<f32>>>,
    device_name: String,
    analyzer: FftAnalyzer,
    drain_l: Vec<f32>,
    drain_r: Vec<f32>,
}

impl AudioCapture {
    /// Opens `device_index` (or an automatically chosen device) and starts the input stream.
    ///
    /// With `InputSource::Auto`, a system-audio/monitor source is preferred when one
    /// can be found, falling back to the default microphone.
    pub fn open(
        device_index: Option<usize>,
        source: InputSource,
        source_name: Option<&str>,
    ) -> Result<Self, String> {
        // An explicit source name wins over everything else.
        if let Some(name) = source_name {
            return Self::open_named(name);
        }

        // An explicit device index wins over the source presets.
        if let Some(index) = device_index {
            let host = cpal::default_host();
            let device = host
                .input_devices()
                .map_err(|e| format!("Failed to enumerate input devices: {e}"))?
                .nth(index)
                .ok_or_else(|| format!("No input device at index {index}"))?;
            return Self::from_device(device, false);
        }

        // Prefer a direct PulseAudio client: it loads only libpulse instead of
        // the whole ALSA plugin chain (PipeWire, JACK, codecs, X11...).
        #[cfg(target_os = "linux")]
        {
            if source.wants_system() {
                match pulse_monitor_source() {
                    Some(monitor) => {
                        if let Ok(capture) = Self::from_pulse(
                            Some(monitor.clone()),
                            format!("pulse: {monitor}"),
                        ) {
                            return Ok(capture);
                        }
                    }
                    None if source == InputSource::System => {
                        return Err(
                            "No system-audio monitor source found. Is PipeWire/PulseAudio running?"
                                .into(),
                        );
                    }
                    None => {}
                }
            } else if let Ok(capture) = Self::from_pulse(None, "pulse: default input".into()) {
                return Ok(capture);
            }
        }

        // Only touch the ALSA/cpal host if the direct PulseAudio path failed.
        let host = cpal::default_host();

        // A monitor/loopback input exposed directly by the audio backend.
        if source.wants_system() {
            if let Some(device) = system_input_device(&host) {
                match Self::from_device(device, true) {
                    Ok(capture) => return Ok(capture),
                    Err(err) if source == InputSource::System => return Err(err),
                    // Auto: fall through to the microphone.
                    Err(_) => {}
                }
            }
        }

        // Linux: ALSA usually does not expose the PulseAudio/PipeWire monitor as
        // an input device, so move only our own stream onto the monitor source.
        // The sound-server PCMs are also much lighter than "default", which
        // probes the JACK/PipeWire plugins too.
        #[cfg(target_os = "linux")]
        if source.wants_system() {
            match pulse_monitor_source() {
                Some(monitor) => {
                    for device in server_input_devices(&host) {
                        if let Ok(capture) = Self::from_device(device, true) {
                            spawn_source_move(monitor);
                            return Ok(capture);
                        }
                    }
                }
                None if source == InputSource::System => {
                    return Err(
                        "No system-audio monitor source found. Is PipeWire/PulseAudio running?"
                            .into(),
                    );
                }
                None => {}
            }
        }

        if source == InputSource::System {
            return Err(
                "No system-audio input found. Expose a monitor/loopback device \
                 (Linux: PipeWire/PulseAudio monitor, macOS: BlackHole, \
                 Windows: Stereo Mix) or pass --mic."
                    .into(),
            );
        }

        let device = host
            .default_input_device()
            .ok_or_else(|| "No input device found".to_string())?;
        Self::from_device(device, false)
    }

    /// Opens a specific source by name: a PulseAudio source on Linux, or any
    /// input device whose name matches.
    fn open_named(name: &str) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        {
            // Validate against the server's sources first: pa_simple_new silently
            // falls back to the default source for unknown names.
            let available = pulse_source_names();
            if available.is_empty() || available.iter().any(|source| source == name) {
                if let Ok(capture) = Self::from_pulse(Some(name.to_string()), format!("pulse: {name}"))
                {
                    return Ok(capture);
                }
            }
        }

        let host = cpal::default_host();
        let device = find_input_device(&host, name)
            .ok_or_else(|| format!("Unknown audio source '{name}'. Try --list."))?;
        Self::from_device(device, false)
    }

    /// Builds a capture for one device. `using_system` only affects the label.
    fn from_device(device: cpal::Device, using_system: bool) -> Result<Self, String> {
        let mut device_name = device.name().unwrap_or_else(|_| "Unknown".into());

        let supported = device
            .default_input_config()
            .map_err(|e| format!("Failed to get default input config for {device_name}: {e}"))?;
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();

        let (prod_l, cons_l) = HeapRb::<f32>::new(RING_CAPACITY).split();
        let (prod_r, cons_r) = HeapRb::<f32>::new(RING_CAPACITY).split();

        let stream = match sample_format {
            SampleFormat::F32 => Self::build_stream::<f32>(&device, &config, prod_l, prod_r),
            SampleFormat::I16 => Self::build_stream::<i16>(&device, &config, prod_l, prod_r),
            SampleFormat::U16 => Self::build_stream::<u16>(&device, &config, prod_l, prod_r),
            other => Err(format!("Unsupported sample format: {other:?}")),
        }?;

        stream
            .play()
            .map_err(|e| format!("Failed to play input stream: {e}"))?;

        if using_system {
            device_name = format!("{device_name} (system audio)");
        }

        Ok(Self {
            _source: CaptureSource::Cpal(stream),
            cons_l,
            cons_r,
            device_name,
            analyzer: FftAnalyzer::new(),
            drain_l: vec![0.0; RING_CAPACITY],
            drain_r: vec![0.0; RING_CAPACITY],
        })
    }

    /// Builds a capture on the direct PulseAudio backend.
    #[cfg(target_os = "linux")]
    fn from_pulse(device: Option<String>, device_name: String) -> Result<Self, String> {
        let (prod_l, cons_l) = HeapRb::<f32>::new(RING_CAPACITY).split();
        let (prod_r, cons_r) = HeapRb::<f32>::new(RING_CAPACITY).split();
        let pulse = crate::pulse::PulseSource::open(device, prod_l, prod_r)?;

        Ok(Self {
            _source: CaptureSource::Pulse(pulse),
            cons_l,
            cons_r,
            device_name,
            analyzer: FftAnalyzer::new(),
            drain_l: vec![0.0; RING_CAPACITY],
            drain_r: vec![0.0; RING_CAPACITY],
        })
    }

    /// Name of the device currently capturing.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Drains new samples and returns the smoothed left/right band levels.
    pub fn analyze(&mut self) -> ([f32; NUM_BANDS], [f32; NUM_BANDS]) {
        let count_l = self.cons_l.pop_slice(&mut self.drain_l);
        let count_r = self.cons_r.pop_slice(&mut self.drain_r);

        self.analyzer
            .analyze(&self.drain_l[..count_l], &self.drain_r[..count_r])
    }

    /// Builds the cpal input stream, splitting interleaved frames into left/right
    /// ring-buffer producers. Mono sources feed both channels.
    fn build_stream<T>(
        device: &cpal::Device,
        config: &StreamConfig,
        mut prod_l: Producer<f32, Arc<HeapRb<f32>>>,
        mut prod_r: Producer<f32, Arc<HeapRb<f32>>>,
    ) -> Result<Stream, String>
    where
        T: Sample + cpal::SizedSample,
        <T as Sample>::Float: Into<f64>,
    {
        let channels = config.channels as usize;
        let err_fn = |err| eprintln!("an error occurred on stream: {err}");

        device
            .build_input_stream(
                config,
                move |data: &[T], _: &cpal::InputCallbackInfo| {
                    // Batch samples on the stack so the realtime callback pays one
                    // `push_slice` per block instead of one `push` per sample.
                    const BATCH: usize = 512;
                    let mut left = [0.0f32; BATCH];
                    let mut right = [0.0f32; BATCH];
                    let mut filled = 0usize;

                    for frame in data.chunks(channels) {
                        let l = sample_to_f32(frame[0]);
                        left[filled] = l;
                        if channels >= 2 {
                            right[filled] = sample_to_f32(frame[1]);
                        } else {
                            // Mono sources feed both channels.
                            right[filled] = l;
                        }
                        filled += 1;

                        if filled == BATCH {
                            // Ring full: drop the remainder, same as `let _ = push(..)`.
                            let _ = prod_l.push_slice(&left);
                            let _ = prod_r.push_slice(&right);
                            filled = 0;
                        }
                    }

                    if filled > 0 {
                        let _ = prod_l.push_slice(&left[..filled]);
                        let _ = prod_r.push_slice(&right[..filled]);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build input stream: {e}"))
    }

}

/// Converts one captured sample into the `f32` range used by the analyzer.
fn sample_to_f32<T>(sample: T) -> f32
where
    T: Sample,
    <T as Sample>::Float: Into<f64>,
{
    sample.to_float_sample().into() as f32
}

/// Redirects process stderr to `/dev/null` for its lifetime, restoring the
/// original descriptor on drop. Used only around noisy C-library calls.
#[cfg(unix)]
struct QuietStderr {
    saved: c_int,
}

#[cfg(unix)]
unsafe extern "C" {
    fn dup(fd: c_int) -> c_int;
    fn dup2(old: c_int, new: c_int) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
}

#[cfg(unix)]
impl QuietStderr {
    fn new() -> Option<Self> {
        const STDERR: c_int = 2;
        const O_WRONLY: c_int = 1;

        // SAFETY: plain file-descriptor operations on the well-known stderr fd.
        unsafe {
            let saved = dup(STDERR);
            if saved < 0 {
                return None;
            }
            let devnull = open(c"/dev/null".as_ptr(), O_WRONLY);
            if devnull < 0 {
                close(saved);
                return None;
            }
            dup2(devnull, STDERR);
            close(devnull);
            Some(Self { saved })
        }
    }
}

#[cfg(unix)]
impl Drop for QuietStderr {
    fn drop(&mut self) {
        // SAFETY: `saved` is the duplicate of stderr taken in `new`.
        unsafe {
            dup2(self.saved, 2);
            close(self.saved);
        }
    }
}

/// No-op on platforms without the POSIX descriptor API.
#[cfg(not(unix))]
struct QuietStderr;

#[cfg(not(unix))]
impl QuietStderr {
    fn new() -> Option<Self> {
        None
    }
}

/// Finds an input device by name: exact (case-insensitive) first, then a
/// case-insensitive substring match.
fn find_input_device(host: &cpal::Host, name: &str) -> Option<cpal::Device> {
    let devices: Vec<cpal::Device> = host.input_devices().ok()?.collect();
    let wanted = name.to_lowercase();
    let mut fallback = None;

    for device in devices {
        let Ok(device_name) = device.name() else {
            continue;
        };
        if device_name.eq_ignore_ascii_case(name) {
            return Some(device);
        }
        if fallback.is_none() && device_name.to_lowercase().contains(&wanted) {
            fallback = Some(device);
        }
    }
    fallback
}

/// Lists the PulseAudio/PipeWire source names accepted by `--source`.
pub fn list_pulse_sources() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        match run_cmd("pactl", &["list", "short", "sources"]) {
            Some(listing) => parse_pulse_sources(&listing),
            None => Vec::new(),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

/// Raw PulseAudio source names, empty when `pactl` is unavailable.
#[cfg(target_os = "linux")]
fn pulse_source_names() -> Vec<String> {
    run_cmd("pactl", &["list", "short", "sources"])
        .map(|listing| parse_pulse_source_names(&listing))
        .unwrap_or_default()
}

/// Parses the source names out of `pactl list short sources`.
#[allow(dead_code)]
fn parse_pulse_source_names(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1).map(str::to_string))
        .collect()
}

/// Parses `pactl list short sources` into displayable entries.
#[allow(dead_code)]
fn parse_pulse_sources(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 3 {
                return None;
            }
            let index = parts[0];
            let name = parts[1];
            let state = parts.last().copied().unwrap_or("?");
            let monitor = if name.ends_with(".monitor") {
                " [monitor]"
            } else {
                ""
            };
            Some(format!("{index}: {name} ({state}){monitor}"))
        })
        .collect()
}

/// Sound-server PCMs to try, cheapest first: `default` probes every ALSA
/// plugin (JACK, PipeWire, OSS...) while `pulse`/`pipewire` load only what the
/// running server needs.
#[cfg(target_os = "linux")]
fn server_input_devices(host: &cpal::Host) -> Vec<cpal::Device> {
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut pulse = None;
    let mut pipewire = None;
    for device in devices {
        match device.name().unwrap_or_default().to_ascii_lowercase().as_str() {
            "pulse" => pulse = Some(device),
            "pipewire" => pipewire = Some(device),
            _ => {}
        }
    }
    [pulse, pipewire].into_iter().flatten().collect()
}

/// Picks an input device that looks like a system-audio loopback.
fn system_input_device(host: &cpal::Host) -> Option<cpal::Device> {
    host.input_devices().ok()?.find(|device| {
        let name = device.name().unwrap_or_default().to_lowercase();
        ["monitor", "stereo mix", "what u hear", "blackhole"]
            .iter()
            .any(|needle| name.contains(needle))
    })
}

/// Runs a command and returns its stdout when it succeeds.
#[cfg(target_os = "linux")]
fn run_cmd(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// Monitor source for the default sink, or the first monitor available.
#[cfg(target_os = "linux")]
fn pulse_monitor_source() -> Option<String> {
    let listing = run_cmd("pactl", &["list", "short", "sources"])?;
    let default_sink = run_cmd("pactl", &["get-default-sink"]);
    parse_monitor_source(&listing, default_sink.as_deref().map(str::trim))
}

/// Parses `pactl list short sources`, preferring the default sink's monitor.
#[allow(dead_code)]
fn parse_monitor_source(listing: &str, default_sink: Option<&str>) -> Option<String> {
    let monitors: Vec<&str> = listing
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .filter(|name| name.contains(".monitor"))
        .collect();

    if let Some(sink) = default_sink {
        let preferred = format!("{sink}.monitor");
        if monitors.contains(&preferred.as_str()) {
            return Some(preferred);
        }
    }
    monitors.first().map(|name| (*name).to_string())
}

/// Finds the source-output index of `app` in `pactl list source-outputs`.
#[allow(dead_code)]
fn parse_source_output_id(listing: &str, app: &str) -> Option<u32> {
    let mut current = None;
    for line in listing.lines() {
        let trimmed = line.trim();
        if let Some(index) = trimmed.strip_prefix("Source Output #") {
            current = index.trim().parse().ok();
        }
        // PipeWire exposes ALSA clients as e.g. `PipeWire ALSA [kramaviz]`,
        // so match the application name as a substring instead of exactly.
        if trimmed.starts_with("application.name = ") && trimmed.contains(app) {
            return current;
        }
    }
    None
}

/// Moves only our stream onto `monitor`, retrying while the server registers it.
#[cfg(target_os = "linux")]
fn spawn_source_move(monitor: String) {
    std::thread::spawn(move || {
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let Some(listing) = run_cmd("pactl", &["list", "source-outputs"]) else {
                continue;
            };
            if let Some(id) = parse_source_output_id(&listing, env!("CARGO_PKG_NAME")) {
                let _ = std::process::Command::new("pactl")
                    .args(["move-source-output", &id.to_string(), &monitor])
                    .output();
                return;
            }
        }
    });
}

/// Precomputed bin range and display skew of one logarithmic band.
#[derive(Clone, Copy, Debug)]
struct BandRange {
    start: usize,
    end: usize,
    skew: f32,
}

impl BandRange {
    /// Computes every band's bin range once at startup.
    fn all() -> [Self; NUM_BANDS] {
        let num_bins = FFT_SIZE / 2;
        let log_min = 1.0f32.ln();
        let log_max = (num_bins as f32).ln();

        std::array::from_fn(|i| {
            let log_start = log_min + (log_max - log_min) * (i as f32 / NUM_BANDS as f32);
            let log_end = log_min + (log_max - log_min) * ((i + 1) as f32 / NUM_BANDS as f32);

            let start = (log_start.exp() as usize).max(1).min(num_bins - 1);
            let end = (log_end.exp() as usize).max(start + 1).min(num_bins);

            Self {
                start,
                end,
                // Slight boost for higher frequencies.
                skew: 1.0 + (i as f32 / NUM_BANDS as f32) * 2.5,
            }
        })
    }
}

/// Stateful FFT pipeline: rolling sample buffers, Hann window, FFT scratch
/// space and the temporal smoothing state. Everything is pre-allocated.
struct FftAnalyzer {
    /// Forward plan is built once; planning on every frame is pure overhead.
    fft: Arc<dyn rustfft::Fft<f32>>,
    /// Logarithmic band mapping, computed once instead of per frame.
    ranges: [BandRange; NUM_BANDS],
    fft_input_l: Vec<Complex<f32>>,
    fft_input_r: Vec<Complex<f32>>,
    fft_scratch: Vec<Complex<f32>>,
    window_table: Vec<f32>,
    raw_buf_l: Vec<f32>,
    raw_buf_r: Vec<f32>,
    spectrum_smooth_l: [f32; NUM_BANDS],
    spectrum_smooth_r: [f32; NUM_BANDS],
}

impl FftAnalyzer {
    fn new() -> Self {
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);

        let window_table = (0..FFT_SIZE)
            .map(|i| {
                let n = i as f32;
                let w =
                    0.5 * (1.0 - (2.0 * std::f32::consts::PI * n / (FFT_SIZE as f32 - 1.0)).cos());
                w
            })
            .collect();

        Self {
            fft,
            ranges: BandRange::all(),
            fft_input_l: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            fft_input_r: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            fft_scratch: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            window_table,
            raw_buf_l: vec![0.0; FFT_SIZE],
            raw_buf_r: vec![0.0; FFT_SIZE],
            spectrum_smooth_l: [0.0; NUM_BANDS],
            spectrum_smooth_r: [0.0; NUM_BANDS],
        }
    }

    /// Runs one analysis frame over the newly captured samples and returns the
    /// smoothed left/right band levels.
    fn analyze(
        &mut self,
        samples_l: &[f32],
        samples_r: &[f32],
    ) -> ([f32; NUM_BANDS], [f32; NUM_BANDS]) {
        // Nothing new captured: reuse the last spectrum instead of doing an FFT.
        if samples_l.is_empty() && samples_r.is_empty() {
            return (self.spectrum_smooth_l, self.spectrum_smooth_r);
        }

        Self::roll_samples(&mut self.raw_buf_l, samples_l);
        Self::roll_samples(&mut self.raw_buf_r, samples_r);

        for (i, w) in self.window_table.iter().enumerate() {
            self.fft_input_l[i] = Complex::new(self.raw_buf_l[i] * w, 0.0);
            self.fft_input_r[i] = Complex::new(self.raw_buf_r[i] * w, 0.0);
        }

        self.fft
            .process_with_scratch(&mut self.fft_input_l, &mut self.fft_scratch);
        self.fft
            .process_with_scratch(&mut self.fft_input_r, &mut self.fft_scratch);

        let mut next_l = [0.0f32; NUM_BANDS];
        let mut next_r = [0.0f32; NUM_BANDS];
        Self::extract_bands(&self.ranges, &self.fft_input_l, &mut next_l);
        Self::extract_bands(&self.ranges, &self.fft_input_r, &mut next_r);

        // 50/50 temporal smoothing: half history, half new frame.
        for i in 0..NUM_BANDS {
            self.spectrum_smooth_l[i] = (self.spectrum_smooth_l[i] + next_l[i]) * 0.5;
            self.spectrum_smooth_r[i] = (self.spectrum_smooth_r[i] + next_r[i]) * 0.5;
        }

        (self.spectrum_smooth_l, self.spectrum_smooth_r)
    }

    /// Appends `samples` to `raw`, keeping only the most recent `raw.len()` values.
    fn roll_samples(raw: &mut [f32], samples: &[f32]) {
        let len = raw.len();
        let pop_len = samples.len();
        if pop_len == 0 {
            return;
        }
        if pop_len >= len {
            raw.copy_from_slice(&samples[pop_len - len..]);
        } else {
            raw.copy_within(pop_len.., 0);
            raw[len - pop_len..].copy_from_slice(samples);
        }
    }

    /// Logarithmic band extraction from precomputed ranges.
    ///
    /// Each band's level is the RMS magnitude of its bins: squared magnitudes are
    /// summed and a single `sqrt` is taken per band instead of one per bin.
    fn extract_bands(
        ranges: &[BandRange; NUM_BANDS],
        fft_output: &[Complex<f32>],
        bands: &mut [f32; NUM_BANDS],
    ) {
        for (band, range) in bands.iter_mut().zip(ranges) {
            let count = (range.end - range.start).max(1) as f32;
            let sum_sq: f32 = fft_output[range.start..range.end]
                .iter()
                .map(|bin| bin.re * bin.re + bin.im * bin.im)
                .sum();
            let avg_amp = (sum_sq / count).sqrt();
            *band = (avg_amp * range.skew / 100.0).clamp(0.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_buffer_keeps_latest_samples() {
        let mut raw = [0.0f32; 4];
        FftAnalyzer::roll_samples(&mut raw, &[1.0, 2.0]);
        assert_eq!(raw, [0.0, 0.0, 1.0, 2.0]);

        FftAnalyzer::roll_samples(&mut raw, &[3.0]);
        assert_eq!(raw, [0.0, 1.0, 2.0, 3.0]);

        // More samples than capacity: only the tail is retained.
        FftAnalyzer::roll_samples(&mut raw, &[4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!(raw, [5.0, 6.0, 7.0, 8.0]);
    }

    #[test]
    fn first_analysis_is_silent_and_does_not_panic() {
        let mut analyzer = FftAnalyzer::new();
        let (left, right) = analyzer.analyze(&[], &[]);
        assert!(left.iter().all(|v| *v == 0.0));
        assert!(right.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn samples_convert_to_float_range() {
        assert_eq!(sample_to_f32(0.5f32), 0.5);
        assert_eq!(sample_to_f32(-1.0f32), -1.0);
        assert!((sample_to_f32(16384i16) - 0.5).abs() < 1e-6);
        assert!((sample_to_f32(-16384i16) + 0.5).abs() < 1e-6);
    }

    #[test]
    fn band_extraction_uses_rms_magnitude() {
        // Every bin has magnitude 5, so each band's RMS is exactly 5.
        let spectrum = vec![Complex::new(3.0, 4.0); FFT_SIZE];
        let mut bands = [0.0f32; NUM_BANDS];
        FftAnalyzer::extract_bands(&BandRange::all(), &spectrum, &mut bands);
        for (i, band) in bands.iter().enumerate() {
            let skew = 1.0 + (i as f32 / NUM_BANDS as f32) * 2.5;
            let expected = (5.0 * skew / 100.0).clamp(0.0, 1.0);
            assert!(
                (band - expected).abs() < 1e-5,
                "band {i}: {band} != {expected}"
            );
        }
    }

    #[test]
    fn band_extraction_handles_zero_spectrum() {
        let spectrum = vec![Complex::new(0.0, 0.0); FFT_SIZE];
        let mut bands = [0.0f32; NUM_BANDS];
        FftAnalyzer::extract_bands(&BandRange::all(), &spectrum, &mut bands);
        assert!(bands.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn monitor_source_prefers_the_default_sink() {
        let listing = "\
0\talsa_output.speakers.monitor\tsuspend
1\talsa_input.mic\tRUNNING
2\talsa_output.headset.monitor\tIDLE
3\talsa_output.speakers\tRUNNING
";
        assert_eq!(
            parse_monitor_source(listing, Some("alsa_output.headset")).as_deref(),
            Some("alsa_output.headset.monitor")
        );
        // Unknown default sink: fall back to the first monitor.
        assert_eq!(
            parse_monitor_source(listing, Some("alsa_output.unknown")).as_deref(),
            Some("alsa_output.speakers.monitor")
        );
        assert_eq!(
            parse_monitor_source(listing, None).as_deref(),
            Some("alsa_output.speakers.monitor")
        );
        assert_eq!(parse_monitor_source("1\talsa_input.mic\tRUNNING\n", None), None);
    }

    #[test]
    fn pulse_sources_are_parsed_and_monitors_marked() {
        let listing = "\
0\talsa_output.speakers.monitor\tPipeWire\ts32le 2ch 48000Hz\tRUNNING
1\talsa_input.mic\tPipeWire\tfloat32le 1ch 48000Hz\tSUSPENDED
malformed
";
        assert_eq!(
            parse_pulse_sources(listing),
            vec![
                "0: alsa_output.speakers.monitor (RUNNING) [monitor]".to_string(),
                "1: alsa_input.mic (SUSPENDED)".to_string(),
            ]
        );
    }

    #[test]
    fn pulse_source_names_are_extracted() {
        let listing = "\
0\talsa_output.speakers.monitor\tPipeWire\ts32le 2ch 48000Hz\tRUNNING
1\talsa_input.mic\tPipeWire\tfloat32le 1ch 48000Hz\tSUSPENDED
";
        assert_eq!(
            parse_pulse_source_names(listing),
            vec![
                "alsa_output.speakers.monitor".to_string(),
                "alsa_input.mic".to_string()
            ]
        );
    }

    #[test]
    fn source_output_id_matches_the_application() {
        let listing = "\
Source Output #41
\tDriver: protocol-native.c
\tapplication.name = \"firefox\"

Source Output #42
\tDriver: protocol-native.c
\tapplication.name = \"PipeWire ALSA [kramaviz]\"
";
        assert_eq!(parse_source_output_id(listing, "kramaviz"), Some(42));
        assert_eq!(parse_source_output_id(listing, "mpv"), None);
    }

    #[test]
    fn window_table_is_hann_shaped() {
        let analyzer = FftAnalyzer::new();
        assert_eq!(analyzer.window_table.len(), FFT_SIZE);
        assert!(analyzer.window_table[0].abs() < 1e-6);
        assert!(analyzer.window_table[FFT_SIZE / 2] > 0.99);
    }
}
