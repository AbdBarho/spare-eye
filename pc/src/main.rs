//! SpareEye for the PC: a tray app that turns the SpareEye Android app into a webcam and a
//! microphone, over USB via adb. All settings live on the phone; this app follows them and changes
//! them from its tray menu.
//!
//! `phone`, `state`, `control`, `video`, `audio` and `ui` are the same on every OS. `windows` holds
//! what the OS supplies: the virtual webcam and mic, the tray, child processes and device names.
#![windows_subsystem = "windows"]

mod audio;
mod control;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod os;
mod phone;
mod state;
mod ui;
mod video;

use std::thread;

fn main() {
    // Command-line uses: "--apply-names <url-encoded name>" (elevated, from this app) and
    // "--autostart on|off" (from install.cmd / uninstall.cmd).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [option, value] = &args[..] {
        match option.as_str() {
            "--apply-names" => std::process::exit(os::apply_names(&phone::url_decode(value))),
            "--autostart" => return os::set_autostart(value == "on"),
            _ => {}
        }
    }
    if !os::single_instance() {
        return; // already running
    }
    let exe = std::env::current_exe().expect("the path of this program");
    if let Err(tool) = state::start(exe.parent().expect("the folder of this program")) {
        let exe = std::env::consts::EXE_SUFFIX;
        os::error_box(&format!("{tool}{exe} not found. Put it next to spareeye{exe} or on PATH."));
        std::process::exit(1);
    }
    os::tray::run(|| {
        thread::spawn(control::worker);
        thread::spawn(video::worker);
        thread::spawn(audio::worker);
    });
    log!("SpareEye quit"); // closing the sockets makes the phone stop streaming
}
