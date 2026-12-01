//! The phone's control connection: adb setup, settings from the phone, commands to it, device names.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;

use crate::phone::{self, Settings};
use crate::{log, os, state};

fn adb(args: &[&str]) {
    let mut command = Command::new(state::adb());
    // not in this app's folder: the adb server keeps the folder it started in open, and outlives this app
    command.current_dir(std::env::temp_dir());
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Ok(mut child) = os::spawn(&mut command) {
        let _ = child.wait();
    }
}

/// Blocks until the phone is attached, forwards the ports and starts the app's service (a no-op if it runs).
fn prepare_phone() {
    adb(&["wait-for-device"]);
    for port in [phone::VIDEO_PORT, phone::AUDIO_PORT, phone::CONTROL_PORT] {
        let port = format!("tcp:{port}");
        adb(&["forward", &port, &port]);
    }
    adb(&["shell", "am", "startservice", "-n", "local.spareeye/.StreamService"]);
}

// The control connection while it is up, for sending commands.
static PHONE: Mutex<Option<TcpStream>> = Mutex::new(None);

/// Sends the phone "set key=value ..." (change settings) or "refocus". Dropped when not connected.
pub fn send(command: &str) {
    let Some(mut phone) = PHONE.lock().unwrap().as_ref().and_then(|s| s.try_clone().ok()) else { return };
    let _ = phone.write_all(format!("{command}\n").as_bytes());
    if !command.starts_with("set focuspos=") && !command.starts_with("set zoom=") {
        log!("sent to phone: {command}"); // not every slider step
    }
}

/// The option that names the devices with admin rights, from `os::rename_devices`.
pub const APPLY_NAMES: &str = "--apply-names";

/// Names the webcam and mic after the phone, when they are not already. Asks at most once per name
/// while running.
fn name_devices(phone_name: String) {
    static ATTEMPTED: Mutex<String> = Mutex::new(String::new());
    let mut attempted = ATTEMPTED.lock().unwrap();
    if *attempted == phone_name || os::device_names_match(&phone_name) {
        return;
    }
    os::rename_devices(&phone_name);
    *attempted = phone_name;
}

fn apply_settings(line: &str) {
    let now = Settings::parse(line);
    let (before, was_connected) = state::update(|s| {
        let before = std::mem::replace(&mut s.phone, now.clone());
        (before, std::mem::replace(&mut s.connected, true))
    });
    if !was_connected {
        log!("phone connected");
    }
    if !was_connected || before.describe() != now.describe() {
        log!("phone settings: {}", now.describe());
    }
    if (before.width, before.height, before.rotate) != (now.width, now.height, now.rotate) {
        state::save_shape(&now);
    }
    if !now.name.is_empty() && (!was_connected || before.name != now.name) {
        thread::spawn(move || name_devices(now.name));
    }
}

pub fn worker() {
    let mut failures = 0;
    loop {
        prepare_phone();
        let mut got_settings = false;
        if let Some(phone) = phone::connect(phone::CONTROL_PORT) {
            *PHONE.lock().unwrap() = phone.try_clone().ok();
            for line in BufReader::new(phone).lines().map_while(Result::ok) {
                if line.starts_with("settings ") {
                    got_settings = true;
                    apply_settings(&line);
                }
            }
            *PHONE.lock().unwrap() = None;
        }
        if state::update(|s| std::mem::replace(&mut s.connected, false)) {
            log!("phone disconnected");
        }
        failures = if got_settings { 0 } else { failures + 1 };
        if failures > 0 {
            thread::sleep(state::backoff(failures)); // the phone is attached but the app does not answer yet
        }
    }
}
