//! Linux: wake events, child processes, device naming, autostart and the small system calls.

pub mod mic;
pub mod webcam;

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use crate::{control, log, phone, state};

pub fn error_box(text: &str) {
    eprintln!("SpareEye: {text}");
    let _ = Command::new("notify-send").args(["SpareEye", text]).status();
}

pub fn open_file(path: &Path) {
    let _ = Command::new("xdg-open").arg(path).spawn();
}

pub fn allow_foreground() {}

/// Wayland lets no app bring its own window to the front, but a new window opens there.
pub fn can_raise_window() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_none()
}

/// The tray needs no message loop here, so this only waits.
pub fn wait_handling_messages(wake: &Wake) {
    wake.wait(None);
}

/// The window's font, fontconfig's system-ui, and its index in the file.
pub fn ui_font() -> Option<(Vec<u8>, u32)> {
    let found = Command::new("fc-match").args(["-f", "%{index} %{file}", "system-ui"]).output().ok()?;
    let found = String::from_utf8(found.stdout).ok()?;
    let (index, file) = found.split_once(' ')?;
    let extension = Path::new(file).extension()?.to_str()?;
    if !["ttf", "otf", "ttc", "otc"].contains(&extension) {
        return None;
    }
    // the upper bits are fontconfig's number of a variable font's style
    Some((fs::read(file).ok()?, index.parse::<u32>().ok()? & 0xFFFF))
}

// ------------------------------------------------------------------ wake

/// An auto-reset signal: `set` wakes the next `wait` (or the one in progress).
pub struct Wake(OwnedFd);

impl Wake {
    pub fn new() -> Wake {
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        assert!(fd >= 0, "an eventfd");
        Wake(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub fn set(&self) {
        unsafe { libc::eventfd_write(self.0.as_raw_fd(), 1) };
    }

    /// Waits until set, at most `timeout` when given.
    pub fn wait(&self, timeout: Option<Duration>) {
        self.wait_or(None, timeout);
    }

    /// Waits until set or until `priority_fd` has an event (POLLPRI).
    fn wait_or(&self, priority_fd: Option<RawFd>, timeout: Option<Duration>) {
        let wake = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let other = libc::pollfd { fd: priority_fd.unwrap_or(-1), events: libc::POLLPRI, revents: 0 };
        let mut fds = [wake, other]; // poll ignores negative fds
        let ms = timeout.map_or(-1, |t| t.as_millis() as i32);
        unsafe {
            libc::poll(fds.as_mut_ptr(), 2, ms);
            libc::eventfd_read(self.0.as_raw_fd(), &mut 0);
        }
    }
}

// ------------------------------------------------------------------ processes

/// Starts `command` as a child that cannot outlive this app. The signal comes when the thread that
/// started it ends, so only call this from threads that live as long as the app.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let die_with_parent = || {
        unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
        Ok(())
    };
    unsafe { command.pre_exec(die_with_parent) }.spawn()
}

/// A pipe that holds `size` bytes, at most the kernel's usual limit of 1 MiB: its reading and writing ends.
pub fn pipe(size: usize) -> io::Result<(File, File)> {
    let (read, write) = io::pipe()?;
    unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETPIPE_SZ, size.min(1 << 20) as libc::c_int) };
    Ok((OwnedFd::from(read).into(), OwnedFd::from(write).into()))
}

// ------------------------------------------------------------------ autostart

pub const AUTOSTART_LABEL: &str = "Start at login";

fn autostart_file() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config = std::env::var_os("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
    config.join("autostart/spareeye.desktop")
}

pub fn autostart_enabled() -> bool {
    autostart_file().exists()
}

/// Starts this program with `option` at login, or not.
pub fn set_autostart(on: bool, option: &str) {
    let file = autostart_file();
    if !on {
        let _ = fs::remove_file(file);
        return;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let entry = format!("[Desktop Entry]\nType=Application\nName=SpareEye\nExec=\"{}\" {option}\n", exe.display());
    let _ = fs::create_dir_all(file.parent().expect("the autostart folder"));
    let _ = fs::write(file, entry);
}

// ------------------------------------------------------------------ device names

// The webcam is "<phone name> Camera" and the mic "<phone name> Mic". The mic is this app's own. The
// webcam's name needs root, so this app starts itself with pkexec ("--apply-names <url-encoded name>").

fn mic_name(phone_name: &str) -> String {
    format!("{} Mic", phone_name.replace('\0', ""))
}

/// True if the webcam and mic already carry the phone's name.
pub fn device_names_match(phone_name: &str) -> bool {
    webcam::named(phone_name) && mic::name() == mic_name(phone_name)
}

/// Gives the webcam and mic the phone's name, asking for admin rights when the webcam's differs.
pub fn rename_devices(phone_name: &str) {
    mic::set_name(mic_name(phone_name));
    if webcam::named(phone_name) {
        return;
    }
    log!("naming the webcam after the phone (admin prompt)");
    let outcome = match run_apply_names(phone_name) {
        Ok(Some(0)) => "ok".into(),
        Ok(Some(webcam::IN_USE)) => "an app has the webcam open, it changes after a reboot".into(),
        Ok(Some(126 | 127)) => "not changed (admin prompt declined)".into(),
        Ok(code) => format!("FAILED ({code:?})"),
        Err(e) => format!("FAILED ({e})"),
    };
    log!("webcam name: {outcome}");
}

fn run_apply_names(phone_name: &str) -> io::Result<Option<i32>> {
    let mut child = Command::new("pkexec")
        .arg(std::env::current_exe()?)
        .args([control::APPLY_NAMES, &phone::url_encode(phone_name)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    // the prompt is answered: let go of the webcam
    let mut line = String::new();
    if let Some(out) = child.stdout.take() {
        let _ = BufReader::new(out).read_line(&mut line);
    }
    state::update(|s| s.webcam_paused = line.trim() == READY);
    let status = child.wait();
    state::update(|s| s.webcam_paused = false);
    Ok(status?.code())
}

const READY: &str = "ready";

/// The root "--apply-names" run. Returns 0 on success.
pub fn apply_names(phone_name: &str) -> i32 {
    println!("{READY}");
    webcam::write_name(&webcam::label(phone_name))
}
