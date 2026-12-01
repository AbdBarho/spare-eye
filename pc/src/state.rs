//! What the workers know, shared with the window; the log; the tools; the remembered webcam shape.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use crate::os::Wake;
use crate::phone::Settings;

/// Workers publish facts here; the window and tray describe them.
#[derive(Clone, PartialEq, Default)]
pub struct State {
    pub connected: bool,
    pub phone: Settings, // last settings received from the phone (last known shape when disconnected)
    pub mic_in_use: bool, // some app on the PC is recording from the mic
    pub window_visible: bool, // it shows the camera's picture and the mic's level
    pub webcam_paused: bool, // closed unless an app uses it, to be renamed
    pub cam_streaming: bool,
    pub mic_streaming: bool,
    pub webcam_error: String, // problems on the PC side, shown after "Error: "
    pub mic_error: String,
}

static STATE: LazyLock<Mutex<Arc<State>>> = LazyLock::new(Mutex::default);

// Set on every change of the state; each worker waits on its own.
pub static VIDEO_WAKE: LazyLock<Wake> = LazyLock::new(Wake::new);
pub static AUDIO_WAKE: LazyLock<Wake> = LazyLock::new(Wake::new);

pub fn get() -> Arc<State> {
    STATE.lock().unwrap().clone()
}

/// Changes the state. A real change wakes the workers and redraws the window and tray.
pub fn update<R>(change: impl FnOnce(&mut State) -> R) -> R {
    let (result, changed) = {
        let mut state = STATE.lock().unwrap();
        let mut new = State::clone(&state);
        let result = change(&mut new);
        let changed = new != **state;
        if changed {
            *state = Arc::new(new);
        }
        (result, changed)
    };
    if changed {
        VIDEO_WAKE.set();
        AUDIO_WAKE.set();
        crate::window::state_changed();
    }
    result
}

/// How long to wait after `failures` failed attempts in a row: 1, 2, 4, 8, 16, then 30 s.
pub fn backoff(failures: u32) -> Duration {
    Duration::from_secs((1 << (failures.max(1) - 1).min(5)).min(30))
}

// ------------------------------------------------------------------ files and tools

struct Paths {
    log: PathBuf,
    shape: PathBuf,
    adb: PathBuf,
    ffmpeg: PathBuf,
}

static PATHS: OnceLock<Paths> = OnceLock::new();

fn paths() -> &'static Paths {
    PATHS.get().expect("state::start ran")
}

pub fn log_path() -> &'static Path {
    &paths().log
}

pub fn adb() -> &'static Path {
    &paths().adb
}

pub fn ffmpeg() -> &'static Path {
    &paths().ffmpeg
}

/// A tool in this app's folder or on PATH.
fn find_tool(app_dir: &Path, name: &'static str) -> Result<PathBuf, &'static str> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(app_dir.to_path_buf()).chain(std::env::split_paths(&path));
    dirs.map(|dir| dir.join(&file)).find(|p| p.is_file()).ok_or(name)
}

/// Starts logging in `dir` (spareeye.log, spareeye.state) and finds adb and ffmpeg. Fails with the
/// name of a missing tool.
pub fn start(dir: &Path) -> Result<(), &'static str> {
    let log = dir.join("spareeye.log");
    if fs::metadata(&log).is_ok_and(|m| m.len() > 1024 * 1024) {
        let _ = fs::remove_file(&log);
    }
    let paths = Paths {
        log,
        shape: dir.join("spareeye.state"),
        adb: find_tool(dir, "adb")?,
        ffmpeg: find_tool(dir, "ffmpeg")?,
    };
    let _ = PATHS.set(paths);
    crate::log!("SpareEye started");
    load_shape();
    Ok(())
}

pub fn log(text: &str) {
    static LOCK: Mutex<()> = Mutex::new(());
    let Some(paths) = PATHS.get() else { return };
    let _lock = LOCK.lock().unwrap();
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&paths.log) {
        let _ = writeln!(file, "{} {text}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::state::log(&format!($($arg)*)) };
}

/// Remembers the webcam's shape, so it is right before the phone is connected.
pub fn save_shape(s: &Settings) {
    let _ = fs::write(&paths().shape, format!("{} {} {}\n", s.width, s.height, s.rotate));
}

fn load_shape() {
    let text = fs::read_to_string(&paths().shape).unwrap_or_default();
    let numbers: Vec<i32> = text.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    if let [width, height, rotate] = numbers[..]
        && width > 0
        && height > 0
    {
        update(|s| (s.phone.width, s.phone.height, s.phone.rotate) = (width, height, rotate));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backoff_doubles_up_to_30_s() {
        let secs: Vec<u64> = (1..=7).map(|n| super::backoff(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30]);
    }
}
