//! Linux: wake events, child processes, autostart and the small system calls.

pub mod mic;
pub mod webcam;

use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

pub fn error_box(text: &str) {
    eprintln!("SpareEye: {text}");
    let _ = Command::new("notify-send").args(["SpareEye", text]).status();
}

pub fn open_file(path: &Path) {
    let _ = Command::new("xdg-open").arg(path).spawn();
}

pub fn allow_foreground() {}

/// The tray needs no message loop here, so this only waits.
pub fn wait_handling_messages(wake: &Wake) {
    wake.wait(None);
}

pub fn ui_font() -> Option<Vec<u8>> {
    None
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

/// A pipe: its reading and writing ends. `size` is left to the kernel, which caps it below a frame anyway.
pub fn pipe(_size: usize) -> io::Result<(File, File)> {
    let (read, write) = io::pipe()?;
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

// The names are fixed: "SpareEye Camera" (set by install.sh) and "SpareEye Mic".

pub fn device_names_match(_phone_name: &str) -> bool {
    true
}

pub fn rename_devices(_phone_name: &str) {}

pub fn apply_names(_phone_name: &str) -> i32 {
    0
}
