//! Named dummy workload for repeatable kramatop / btop comparison demos.
//!
//! Each worker sets its Linux `comm` name with `prctl(PR_SET_NAME)` so both
//! monitors show the same recognizable process rows.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(unix)]
fn set_name(name: &str) {
    let c_name = std::ffi::CString::new(name).expect("worker name has no NUL");
    // Linux comm is 15 bytes + NUL; PREFIX + role stays within that limit.
    unsafe {
        libc::prctl(libc::PR_SET_NAME, c_name.as_ptr(), 0, 0, 0);
    }
}

#[cfg(not(unix))]
fn set_name(_name: &str) {}

fn work(role: &str, deadline_ms: u64) {
    set_name(role);
    let deadline = Instant::now() + Duration::from_millis(deadline_ms.saturating_sub(now_millis()));
    match role {
        "kramademo_cpu1" | "kramademo_cpu2" => {
            let mut spin = 0_u64;
            while Instant::now() < deadline {
                spin = spin.wrapping_add(1);
                if spin & 0x3ff == 0 {
                    std::hint::spin_loop();
                }
            }
            if spin == u64::MAX {
                eprintln!("spin overflow");
            }
        }
        "kramademo_mem1" => {
            let mut pages = vec![0_u8; 128 * 1024 * 1024];
            for page in pages.chunks_mut(4096) {
                page[0] = 1;
            }
            pages[0] ^= 1;
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "kramademo_focus" => {
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        other => panic!("unknown worker role: {other}"),
    }
}

fn spawn_worker(role: &str, deadline_ms: u64) -> Child {
    let exe = env::current_exe().expect("current executable");
    Command::new(exe)
        .arg("--child")
        .arg(role)
        .arg("--deadline")
        .arg(deadline_ms.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn demo worker")
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) == Some("--child") {
        let role = args[2].clone();
        let deadline = args
            .windows(2)
            .find(|w| w[0] == "--deadline")
            .and_then(|w| w[1].parse::<u64>().ok())
            .unwrap_or_else(|| now_millis() + 60_000);
        work(&role, deadline);
        return;
    }

    let seconds = args
        .windows(2)
        .find(|w| w[0] == "--seconds")
        .and_then(|w| w[1].parse::<u64>().ok())
        .unwrap_or(60);
    let pidfile = args
        .windows(2)
        .find(|w| w[0] == "--pidfile")
        .map(|w| PathBuf::from(&w[1]));

    set_name("kramademo_main");
    let deadline = now_millis() + seconds * 1000;
    let roles = [
        "kramademo_cpu1",
        "kramademo_cpu2",
        "kramademo_mem1",
        "kramademo_focus",
    ];
    let mut children: Vec<Child> = roles
        .iter()
        .map(|role| spawn_worker(role, deadline))
        .collect();
    if let Some(path) = &pidfile {
        let mut pids = vec![std::process::id().to_string()];
        pids.extend(children.iter().map(|child| child.id().to_string()));
        let _ = fs::write(path, pids.join("\n"));
    }
    for child in &mut children {
        let _ = child.wait();
    }
    if let Some(path) = pidfile {
        let _ = fs::remove_file(path);
    }
}
