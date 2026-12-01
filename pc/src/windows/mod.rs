//! Windows: wake events, child processes, device naming, autostart and the small system calls.

pub mod mic;
pub mod webcam;

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::{ChildExt, CommandExt};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::LazyLock;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetErrorMode};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateEventW, GetExitCodeProcess, INFINITE, ResumeThread, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, DispatchMessageW, GetSystemMetrics, MB_ICONERROR, MSG, MessageBoxW,
    MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, SM_SHUTTINGDOWN, SW_HIDE, SW_SHOWNORMAL,
    TranslateMessage,
};
use windows::core::{PCWSTR, w};
use windows_registry::CURRENT_USER;

use crate::{control, log, phone};

/// A NUL-terminated UTF-16 copy of `s`, for PCWSTR arguments.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn error_box(text: &str) {
    unsafe { MessageBoxW(None, PCWSTR(wide(text).as_ptr()), w!("SpareEye"), MB_ICONERROR) };
}

/// Lets the copy of SpareEye already running bring its window to the front.
pub fn allow_foreground() {
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

pub fn can_raise_window() -> bool {
    true
}

/// Waits until `wake` is set, handling this thread's window messages meanwhile: the tray icon's,
/// while no window runs the message loop.
pub fn wait_handling_messages(wake: &Wake) {
    unsafe {
        while MsgWaitForMultipleObjects(Some(&[wake.0]), false, INFINITE, QS_ALLINPUT) != WAIT_OBJECT_0 {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

/// The window's font, Segoe UI, and its index in the file.
pub fn ui_font() -> Option<(Vec<u8>, u32)> {
    let windows = std::env::var_os("WINDIR")?;
    Some((std::fs::read(Path::new(&windows).join(r"Fonts\segoeui.ttf")).ok()?, 0))
}

pub fn open_file(path: &Path) {
    let path = wide(&path.to_string_lossy());
    unsafe { ShellExecuteW(None, w!("open"), PCWSTR(path.as_ptr()), None, None, SW_SHOWNORMAL) };
}

// ------------------------------------------------------------------ wake

/// An auto-reset signal: `set` wakes the next `wait` (or the one in progress). The webcam and mic
/// wait on `handle` together with their own events.
pub struct Wake(HANDLE);

unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}

impl Wake {
    pub fn new() -> Wake {
        Wake(unsafe { CreateEventW(None, false, false, None) }.expect("an event"))
    }

    pub fn set(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }

    /// Waits until set, at most `timeout` when given.
    pub fn wait(&self, timeout: Option<Duration>) {
        let ms = timeout.map_or(INFINITE, |t| t.as_millis() as u32);
        unsafe { WaitForSingleObject(self.0, ms) };
    }

    pub fn handle(&self) -> HANDLE {
        self.0
    }
}

// ------------------------------------------------------------------ processes

struct Job(HANDLE);
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

// Children are in a job that kills them when this app ends, however it ends. Their own children are not:
// adb starts its server, and killing that mid-transfer may hang the connection to the phone.
static JOB: LazyLock<Job> = LazyLock::new(|| unsafe {
    let job = CreateJobObjectW(None, None).expect("a job object");
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &raw const limits as _, size);
    Job(job)
});

/// Starts `command` with no window, as a child that cannot outlive this app.
///
/// Not while Windows shuts down: it ends adb first, and a new adb then fails to start, with an error box. One
/// that slips through fails without the box, as children inherit the error mode.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    if unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0 {
        return Err(io::Error::other("Windows is shutting down"));
    }
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    let child = command.creation_flags((CREATE_NO_WINDOW | CREATE_SUSPENDED).0).spawn()?;
    unsafe {
        let _ = AssignProcessToJobObject(JOB.0, HANDLE(child.as_raw_handle()));
        ResumeThread(HANDLE(child.main_thread_handle().as_raw_handle()));
    }
    Ok(child)
}

/// A pipe that holds `size` bytes: its reading and writing ends.
pub fn pipe(size: usize) -> io::Result<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut read, &mut write, None, size as u32)?;
        Ok((OwnedHandle::from_raw_handle(read.0).into(), OwnedHandle::from_raw_handle(write.0).into()))
    }
}

// ------------------------------------------------------------------ autostart

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "SpareEye";
pub const AUTOSTART_LABEL: &str = "Start with Windows";

pub fn autostart_enabled() -> bool {
    CURRENT_USER.open(RUN_KEY).is_ok_and(|key| key.get_string(RUN_VALUE).is_ok())
}

/// Starts this program with `option` at login, or not.
pub fn set_autostart(on: bool, option: &str) {
    let Ok(key) = CURRENT_USER.create(RUN_KEY) else { return };
    let exe = std::env::current_exe().unwrap_or_default();
    let _ = if on {
        key.set_string(RUN_VALUE, format!("\"{}\" {option}", exe.display()))
    } else {
        key.remove_value(RUN_VALUE)
    };
}

// ------------------------------------------------------------------ device names

// The webcam is "<phone name> Camera" and the mic "<phone name> Mic". Both names live in
// machine-wide places that need admin rights, so when they differ from the phone's name this app
// starts an elevated copy of itself ("--apply-names <url-encoded name>"), which asks once through UAC.

fn webcam_name(phone_name: &str) -> String {
    format!("{phone_name} Camera")
}

fn mic_name(phone_name: &str) -> String {
    format!("{phone_name} Mic")
}

fn init_com() {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}

/// True if the webcam and mic already carry the phone's name.
pub fn device_names_match(phone_name: &str) -> bool {
    init_com();
    webcam::read_name() == webcam_name(phone_name) && mic::read_name() == mic_name(phone_name)
}

/// Gives the webcam and mic the phone's name, asking for admin rights. Logs the outcome.
pub fn rename_devices(phone_name: &str) {
    let exe = wide(&std::env::current_exe().unwrap_or_default().to_string_lossy());
    let args = wide(&format!("{} {}", control::APPLY_NAMES, phone::url_encode(phone_name)));
    let mut run = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    log!("naming webcam and mic after the phone (admin prompt)");
    if unsafe { ShellExecuteExW(&mut run) }.is_err() || run.hProcess.is_invalid() {
        log!("device names not changed (admin prompt declined)");
        return;
    }
    let mut code = 3;
    unsafe {
        WaitForSingleObject(run.hProcess, INFINITE);
        let _ = GetExitCodeProcess(run.hProcess, &mut code);
        let _ = windows::Win32::Foundation::CloseHandle(run.hProcess);
    }
    let outcome = |failed: bool| if failed { "FAILED" } else { "ok" };
    log!("device names: webcam {}, mic {}", outcome(code & 1 != 0), outcome(code & 2 != 0));
}

/// The elevated "--apply-names" run. Returns 0 on success; bit 1 = webcam failed, bit 2 = mic failed.
pub fn apply_names(phone_name: &str) -> i32 {
    init_com();
    let webcam = webcam::write_name(&webcam_name(phone_name));
    let mic = mic::write_name(&mic_name(phone_name));
    (!webcam as i32) | (!mic as i32) << 1
}
