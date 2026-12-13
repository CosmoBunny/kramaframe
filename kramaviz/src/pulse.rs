//! Minimal PulseAudio capture through `libpulse-simple`.
//!
//! Talking to the sound server directly avoids the ALSA plugin chain that
//! drags PipeWire, JACK, X11 and dozens of codec libraries into the process.
//! Only `libpulse-simple` / `libpulse` are loaded.
#![cfg(target_os = "linux")]

use std::ffi::{CString, c_char, c_int, c_void};
use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use ringbuf::{HeapRb, Producer};

/// Interleaved stereo frames read per blocking call (1024 frames = ~21 ms at 48 kHz).
const READ_FRAMES: usize = 1024;
const SAMPLE_RATE: u32 = 48_000;

/// `pa_stream_direction_t::PA_STREAM_RECORD`.
const PA_STREAM_RECORD: c_int = 2;
/// `pa_sample_format_t::PA_SAMPLE_FLOAT32LE`.
const PA_SAMPLE_FLOAT32LE: c_int = 5;

/// `pa_sample_spec` from the PulseAudio C API.
#[repr(C)]
struct PaSampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

/// `pa_buffer_attr`; `u32::MAX` means "use the server default" (`-1`).
#[repr(C)]
struct PaBufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

/// Opaque `pa_simple` handle.
#[repr(C)]
struct PaSimple {
    _private: [u8; 0],
}

/// Wrapper that lets the raw handle move into the reader thread.
struct SendHandle(*mut PaSimple);

// SAFETY: the handle is created on this thread and then owned exclusively by
// one spawned thread; no other thread reads or frees it.
unsafe impl Send for SendHandle {}

impl SendHandle {
    fn get(&self) -> *mut PaSimple {
        self.0
    }
}

#[link(name = "pulse-simple")]
unsafe extern "C" {
    fn pa_simple_new(
        server: *const c_char,
        name: *const c_char,
        dir: c_int,
        dev: *const c_char,
        stream_name: *const c_char,
        ss: *const PaSampleSpec,
        map: *const c_void,
        attr: *const PaBufferAttr,
        error: *mut c_int,
    ) -> *mut PaSimple;
    fn pa_simple_read(s: *mut PaSimple, data: *mut c_void, bytes: usize, error: *mut c_int)
    -> c_int;
    fn pa_simple_free(s: *mut PaSimple);
}

#[link(name = "pulse")]
unsafe extern "C" {
    fn pa_strerror(error: c_int) -> *const c_char;
}

/// A live PulseAudio recording stream feeding the two ring-buffer producers.
pub struct PulseSource {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PulseSource {
    /// Records interleaved stereo f32 from `device` (or the default source when
    /// `None`) and pushes deinterleaved samples into the producers.
    pub fn open(
        device: Option<String>,
        mut prod_l: Producer<f32, Arc<HeapRb<f32>>>,
        mut prod_r: Producer<f32, Arc<HeapRb<f32>>>,
    ) -> Result<Self, String> {
        let app_name = CString::new("kramaviz").map_err(|e| e.to_string())?;
        let stream_name = CString::new("spectrum").map_err(|e| e.to_string())?;
        let device = match device {
            Some(name) => Some(CString::new(name).map_err(|e| e.to_string())?),
            None => None,
        };
        let device_ptr = device.as_ref().map_or(null(), |name| name.as_ptr());

        let spec = PaSampleSpec {
            format: PA_SAMPLE_FLOAT32LE,
            rate: SAMPLE_RATE,
            channels: 2,
        };
        let attr = PaBufferAttr {
            maxlength: u32::MAX,
            tlength: u32::MAX,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            // Small fragments keep the visualizer responsive.
            fragsize: (READ_FRAMES * 2 * std::mem::size_of::<f32>()) as u32,
        };

        let mut error = 0;
        // SAFETY: all pointers are valid for the duration of the call; the
        // optional strings outlive it, and null means "server default".
        let handle = unsafe {
            pa_simple_new(
                null(),
                app_name.as_ptr(),
                PA_STREAM_RECORD,
                device_ptr,
                stream_name.as_ptr(),
                &spec,
                null(),
                &attr,
                &mut error,
            )
        };
        if handle.is_null() {
            return Err(unsafe { error_message(error) });
        }

        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = SendHandle(handle);
        let thread = thread::spawn(move || {
            // Call through the wrapper so the whole (Send) handle is captured,
            // not just the raw pointer field.
            let handle = handle.get();
            let mut buffer = [0f32; READ_FRAMES * 2];
            let bytes = std::mem::size_of_val(&buffer);
            while !thread_stop.load(Ordering::Relaxed) {
                let mut error = 0;
                // SAFETY: `handle` is valid until freed below and `buffer` is
                // exactly `bytes` long.
                let result =
                    unsafe { pa_simple_read(handle, buffer.as_mut_ptr() as *mut c_void, bytes, &mut error) };
                if result < 0 {
                    break;
                }
                for frame in buffer.chunks_exact(2) {
                    let _ = prod_l.push(frame[0]);
                    let _ = prod_r.push(frame[1]);
                }
            }
            // SAFETY: the handle is owned by this thread and freed exactly once.
            unsafe { pa_simple_free(handle) };
        });

        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for PulseSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Turns a PulseAudio error code into a readable message.
///
/// # Safety
/// `pa_strerror` returns a valid NUL-terminated string for any code.
unsafe fn error_message(code: c_int) -> String {
    let message = unsafe { pa_strerror(code) };
    if message.is_null() {
        return format!("PulseAudio error {code}");
    }
    unsafe { std::ffi::CStr::from_ptr(message) }
        .to_string_lossy()
        .into_owned()
}
