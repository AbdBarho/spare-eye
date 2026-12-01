//! SpareEye for the PC: a tray app that turns the SpareEye Android app into a webcam and a
//! microphone, over USB via adb. All settings live on the phone; this app follows them and changes
//! them from its window.
//!
//! `phone`, `state`, `control`, `video`, `audio`, `ui` and `window` are the same on every OS.
//! `windows` and `linux` hold what the OS supplies: the virtual webcam and mic, child processes, device names.
#![windows_subsystem = "windows"]

mod audio;
mod control;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod os;
#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod os;
mod phone;
mod state;
mod ui;
mod video;
mod window;

use std::thread;

fn main() {
    // Command-line uses: "--apply-names <url-encoded name>" (elevated, from this app),
    // "--autostart on|off" (from install.cmd / uninstall.cmd) and window::TRAY_ONLY (from autostart).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [option, value] = &args[..] {
        match option.as_str() {
            control::APPLY_NAMES => std::process::exit(os::apply_names(&phone::url_decode(value))),
            "--autostart" => return window::set_autostart(value == "on"),
            _ => {}
        }
    }
    let show = args.first().is_none_or(|a| a != window::TRAY_ONLY);
    if !window::single_instance(show) {
        return; // already running; it shows its window
    }
    let exe = std::env::current_exe().expect("the path of this program");
    if let Err(tool) = state::start(exe.parent().expect("the folder of this program")) {
        let exe = std::env::consts::EXE_SUFFIX;
        os::error_box(&format!("{tool}{exe} not found. Put it next to spareeye{exe} or on PATH."));
        std::process::exit(1);
    }
    thread::spawn(control::worker);
    thread::spawn(video::worker);
    thread::spawn(audio::worker);
    window::run(show);
    log!("SpareEye quit"); // closing the sockets makes the phone stop streaming
}
