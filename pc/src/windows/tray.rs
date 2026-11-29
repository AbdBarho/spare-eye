//! Windows: the tray icon, its menu and the zoom and focus window.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BITMAPINFO, BITMAPV5HEADER, COLOR_GRAYTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, CreateBitmap,
    CreateDIBSection, CreateFontIndirectW, DIB_RGB_COLORS, DeleteObject, GetDC, GetMonitorInfoW, GetSysColor,
    GetSysColorBrush, HDC, HFONT, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ReleaseDC, SetBkColor,
    SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TBM_SETPAGESIZE, TBM_SETPOS, TBM_SETRANGE, TBS_HORZ,
    TBS_NOTICKS, TRACKBAR_CLASSW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus, VK_ESCAPE};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::wide;
use crate::state;
use crate::ui::{self, Action, Adjust, Item, Slider, SliderView, Status};
use crate::{control, os};

const WM_APP_STATUS: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;

// not in the windows crate
const TBM_GETPOS: u32 = WM_USER;
const SS_RIGHT: u32 = 2;

// The hidden window that owns the tray icon; workers post to it.
static WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Redraws the tray on its own thread. Called after every change of the state, on any thread.
pub fn state_changed() {
    let window = WINDOW.load(Ordering::Relaxed);
    if !window.is_null() {
        let _ = unsafe { PostMessageW(Some(HWND(window)), WM_APP_STATUS, WPARAM(0), LPARAM(0)) };
    }
}

fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None) }.expect("this program's module").into()
}

// ------------------------------------------------------------------ tray icon

fn make_icon(connected: bool, streaming: bool) -> HICON {
    let size = ui::ICON_SIZE;
    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: size,
        bV5Height: -size,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5RedMask: 0x00FF0000,
        bV5GreenMask: 0x0000FF00,
        bV5BlueMask: 0x000000FF,
        bV5AlphaMask: 0xFF000000,
        ..Default::default()
    };
    let pixels = ui::icon_pixels(connected, streaming);
    unsafe {
        let mut bits = std::ptr::null_mut();
        let dc = GetDC(None);
        let color =
            CreateDIBSection(Some(dc), &raw const header as *const BITMAPINFO, DIB_RGB_COLORS, &mut bits, None, 0);
        ReleaseDC(None, dc);
        let color = color.expect("a bitmap for the tray icon");
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).expect("the tray icon");
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

thread_local! {
    static ICONS: Cell<[[HICON; 2]; 2]> = const { Cell::new([[HICON(std::ptr::null_mut()); 2]; 2]) }; // [connected][streaming], drawn once
    static ADJUST_WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static CONTROLS: Cell<[SliderControls; 2]> = const { Cell::new([SliderControls::NONE; 2]) }; // zoom, focus
    static ADJUST: RefCell<Adjust> = RefCell::new(Adjust::default());
    static UI_FONT: Cell<HFONT> = const { Cell::new(HFONT(std::ptr::null_mut())) };
}

fn update_tray(window: HWND, add: bool) {
    let status = Status::of(&state::get());
    let mut icons = ICONS.get();
    let icon = &mut icons[status.connected as usize][status.streaming as usize];
    if icon.is_invalid() {
        *icon = make_icon(status.connected, status.streaming);
    }
    let mut tray = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: *icon,
        ..Default::default()
    };
    ICONS.set(icons);
    let tip: Vec<u16> = status.tooltip().encode_utf16().take(tray.szTip.len() - 1).collect();
    tray.szTip[..tip.len()].copy_from_slice(&tip);
    let _ = unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &tray) };
}

// ------------------------------------------------------------------ zoom and focus window

// A small window with zoom and manual focus sliders, kept open while the user watches the webcam
// picture in their app.

#[derive(Clone, Copy)]
struct SliderControls {
    label: HWND,
    track: HWND,
    value: HWND,
}

impl SliderControls {
    const NONE: SliderControls = SliderControls {
        label: HWND(std::ptr::null_mut()),
        track: HWND(std::ptr::null_mut()),
        value: HWND(std::ptr::null_mut()),
    };

    fn pos(&self) -> i32 {
        unsafe { SendMessageW(self.track, TBM_GETPOS, None, None) }.0 as i32
    }

    fn set_text(&self, text: &str) {
        let _ = unsafe { SetWindowTextW(self.value, PCWSTR(wide(text).as_ptr())) };
    }

    fn sync(&self, view: SliderView) {
        for control in [self.label, self.track, self.value] {
            let _ = unsafe { EnableWindow(control, view.enabled) };
        }
        if view.update {
            if self.pos() != view.pos {
                unsafe { SendMessageW(self.track, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(view.pos as isize))) };
            }
            self.set_text(&view.text);
        }
    }
}

fn sync_adjust_window() {
    if ADJUST_WINDOW.get().is_invalid() {
        return;
    }
    let s = state::get();
    let [zoom, focus] = CONTROLS.get();
    let (zoom_view, focus_view) = ADJUST.with_borrow_mut(|a| (a.zoom(&s, zoom.pos()), a.focus(&s)));
    zoom.sync(zoom_view);
    focus.sync(focus_view);
}

extern "system" fn adjust_proc(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_HSCROLL => {
                let [zoom, focus] = CONTROLS.get();
                let (slider, controls) =
                    if lp.0 == zoom.track.0 as isize { (Slider::Zoom, zoom) } else { (Slider::Focus, focus) };
                if let Some(text) = ADJUST.with_borrow_mut(|a| a.moved(&state::get(), slider, controls.pos())) {
                    controls.set_text(&text);
                }
                return LRESULT(0);
            }
            WM_CTLCOLORSTATIC => {
                // labels and sliders on the window's background
                let (dc, control) = (HDC(wp.0 as _), HWND(lp.0 as _));
                SetBkColor(dc, COLORREF(GetSysColor(COLOR_WINDOW)));
                let text = if IsWindowEnabled(control).as_bool() { COLOR_WINDOWTEXT } else { COLOR_GRAYTEXT };
                SetTextColor(dc, COLORREF(GetSysColor(text)));
                return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
            }
            WM_ACTIVATE => {
                let active = (wp.0 & 0xFFFF) as u32 != WA_INACTIVE;
                ADJUST.with_borrow_mut(|a| a.activated(active));
                if !active {
                    sync_adjust_window(); // show changes made on the phone meanwhile
                }
            }
            WM_DESTROY => {
                ADJUST_WINDOW.set(HWND::default());
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(window, message, wp, lp)
    }
}

/// Opens the window near `at` (the tray menu's position), or brings it forward, with the focus or zoom
/// slider taking keyboard input.
fn show_adjust_window(at: POINT, focus_first: bool) {
    unsafe {
        if ADJUST_WINDOW.get().is_invalid() {
            let class = w!("SpareEyeAdjust");
            if UI_FONT.get().is_invalid() {
                // first use
                let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                    dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                    dwICC: ICC_BAR_CLASSES,
                });
                let mut metrics =
                    NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
                let _ = SystemParametersInfoW(
                    SPI_GETNONCLIENTMETRICS,
                    metrics.cbSize,
                    Some(&raw mut metrics as _),
                    Default::default(),
                );
                UI_FONT.set(CreateFontIndirectW(&metrics.lfMessageFont));
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(adjust_proc),
                    hInstance: instance(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                    lpszClassName: class,
                    ..Default::default()
                });
            }
            let (style, ex_style) = (WS_POPUP | WS_CAPTION | WS_SYSMENU, WS_EX_TOOLWINDOW | WS_EX_TOPMOST);
            let mut r = RECT { left: 0, top: 0, right: 400, bottom: 92 };
            let _ = AdjustWindowRectEx(&mut r, style, false, ex_style);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut monitor);
            let work = monitor.rcWork;
            let x = (at.x - w).clamp(work.left, (work.right - w).max(work.left));
            let y = (at.y - h - 8).clamp(work.top, (work.bottom - h).max(work.top));
            ADJUST.set(Adjust::default());
            let Ok(window) = CreateWindowExW(
                ex_style,
                class,
                w!("Zoom and focus"),
                style,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(instance()),
                None,
            ) else {
                return;
            };
            ADJUST_WINDOW.set(window);
            // label | slider | value, one row each
            let child = |class: PCWSTR, text: PCWSTR, style: u32, x: i32, y: i32, w: i32, h: i32| {
                let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
                CreateWindowExW(
                    Default::default(),
                    class,
                    text,
                    style,
                    x,
                    y,
                    w,
                    h,
                    Some(window),
                    None,
                    Some(instance()),
                    None,
                )
                .unwrap_or_default()
            };
            let row = |label: PCWSTR, top: i32| {
                let controls = SliderControls {
                    label: child(w!("STATIC"), label, 0, 12, top + 7, 52, 20),
                    track: child(TRACKBAR_CLASSW, w!(""), WS_TABSTOP.0 | TBS_HORZ | TBS_NOTICKS, 64, top, 264, 30),
                    value: child(w!("STATIC"), w!(""), SS_RIGHT, 328, top + 7, 60, 20),
                };
                for text in [controls.label, controls.value] {
                    SendMessageW(text, WM_SETFONT, Some(WPARAM(UI_FONT.get().0 as usize)), Some(LPARAM(1)));
                }
                SendMessageW(controls.track, TBM_SETRANGE, Some(WPARAM(1)), Some(LPARAM(100 << 16)));
                SendMessageW(controls.track, TBM_SETPAGESIZE, None, Some(LPARAM(5)));
                controls
            };
            CONTROLS.set([row(w!("Zoom"), 12), row(w!("Focus"), 50)]);
            sync_adjust_window();
            let _ = ShowWindow(window, SW_SHOW);
        }
        let _ = SetForegroundWindow(ADJUST_WINDOW.get());
        let [zoom, focus] = CONTROLS.get();
        let _ = SetFocus(Some(if focus_first { focus.track } else { zoom.track }));
    }
}

// ------------------------------------------------------------------ tray menu

/// Adds `items` to `menu`; command ids are 1 + the item's index in `actions`.
unsafe fn append_items<'a>(menu: HMENU, items: &'a [Item], actions: &mut Vec<&'a Action>) {
    unsafe {
        for item in items {
            let grayed = |enabled: bool| if enabled { MF_STRING } else { MF_GRAYED };
            let _ = match item {
                Item::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, None),
                Item::Info(label) => AppendMenuW(menu, MF_GRAYED, 0, PCWSTR(wide(label).as_ptr())),
                Item::Submenu { label, enabled, items } => {
                    let Ok(sub) = CreatePopupMenu() else { continue };
                    append_items(sub, items, actions);
                    AppendMenuW(menu, MF_POPUP | grayed(*enabled), sub.0 as usize, PCWSTR(wide(label).as_ptr()))
                }
                Item::Choice { label, enabled, checked, radio, action } => {
                    actions.push(action);
                    let id = actions.len();
                    let check = if *checked { MF_CHECKED } else { MF_UNCHECKED };
                    let added = AppendMenuW(menu, check | grayed(*enabled), id, PCWSTR(wide(label).as_ptr()));
                    if *radio {
                        let info = MENUITEMINFOW {
                            cbSize: size_of::<MENUITEMINFOW>() as u32,
                            fMask: MIIM_FTYPE,
                            fType: MFT_RADIOCHECK,
                            ..Default::default()
                        };
                        let _ = SetMenuItemInfoW(menu, id as u32, false, &info);
                    }
                    added
                }
            };
        }
    }
}

fn show_menu(window: HWND) {
    let items = ui::menu(&state::get(), os::AUTOSTART_LABEL, os::autostart_enabled());
    let mut actions = Vec::new();
    let mut at = POINT::default();
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        append_items(menu, &items, &mut actions);
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, window, None).0 as usize;
        let _ = DestroyMenu(menu); // and its submenus
        chosen
    };
    let Some(action) = chosen.checked_sub(1).and_then(|i| actions.get(i)) else { return };
    match action {
        Action::Phone(command) => {
            control::send(command);
            if command == "set focus=manual" {
                show_adjust_window(at, true); // the distance is what manual focus is for
            }
        }
        Action::ShowAdjust => show_adjust_window(at, false),
        Action::ToggleAutostart => os::set_autostart(!os::autostart_enabled()),
        Action::OpenLog => os::open_file(state::log_path()),
        Action::Quit => {
            let _ = unsafe { DestroyWindow(window) };
        }
    }
}

thread_local! {
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

extern "system" fn window_proc(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_APP_STATUS => {
            update_tray(window, false);
            sync_adjust_window();
        }
        WM_APP_TRAY => {
            if matches!(lp.0 as u32 & 0xFFFF, WM_RBUTTONUP | WM_LBUTTONUP) {
                show_menu(window);
            }
        }
        WM_DESTROY => unsafe {
            let tray = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: window,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &tray);
            PostQuitMessage(0);
        },
        // Explorer restarted: put the icon back
        _ if message == TASKBAR_CREATED.get() => update_tray(window, true),
        _ => return unsafe { DefWindowProcW(window, message, wp, lp) },
    }
    LRESULT(0)
}

/// Shows the tray icon, calls `start` and runs until Quit is chosen.
pub fn run(start: impl FnOnce()) {
    unsafe {
        let class = w!("SpareEyeTray");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance(),
            lpszClassName: class,
            ..Default::default()
        });
        // a hidden top-level window (not message-only) so it receives the TaskbarCreated broadcast
        let window = CreateWindowExW(
            Default::default(),
            class,
            w!("SpareEye"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance()),
            None,
        )
        .expect("the tray's window");
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        update_tray(window, true);
        WINDOW.store(window.0, Ordering::Relaxed);
        start();

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let adjust = ADJUST_WINDOW.get();
            let escape = message.message == WM_KEYDOWN && message.wParam.0 == VK_ESCAPE.0 as usize;
            if escape && !adjust.is_invalid() && (message.hwnd == adjust || IsChild(adjust, message.hwnd).as_bool()) {
                let _ = DestroyWindow(adjust);
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
