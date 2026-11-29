// SpareEye for Windows: a tray app that turns the SpareEye Android app into a webcam and a
// microphone (through VB-Cable), over USB via adb. All settings live on the phone; this app follows
// them and changes them from its tray menu. The shared logic is in ../core.

#include "win.h"

#include <shellapi.h>
#include <commctrl.h>

#include <algorithm>

#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")
#pragma comment(lib, "comctl32.lib")
#pragma comment(linker, "\"/manifestdependency:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'\"")

namespace spareeye {
namespace {

const wchar_t RUN_KEY[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const wchar_t RUN_VALUE[] = L"SpareEye";

constexpr UINT WM_APP_STATUS = WM_APP + 1;
constexpr UINT WM_APP_TRAY = WM_APP + 2;

HWND window;

bool autostartEnabled() {
    return RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, nullptr, nullptr, nullptr) == ERROR_SUCCESS;
}

void setAutostart(bool on) {
    if (on) regSetString(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, L"\"" + exePath.wstring() + L"\"");
    else RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
}

// ------------------------------------------------------------------ tray icon

HICON makeIcon(bool connected, bool streaming) {
    const int S = TRAY_ICON_SIZE;
    BITMAPV5HEADER bh{};
    bh.bV5Size = sizeof(bh);
    bh.bV5Width = S;
    bh.bV5Height = -S;
    bh.bV5Planes = 1;
    bh.bV5BitCount = 32;
    bh.bV5Compression = BI_BITFIELDS;
    bh.bV5RedMask = 0x00FF0000;
    bh.bV5GreenMask = 0x0000FF00;
    bh.bV5BlueMask = 0x000000FF;
    bh.bV5AlphaMask = 0xFF000000;
    void* bits = nullptr;
    HDC dc = GetDC(nullptr);
    HBITMAP color = CreateDIBSection(dc, (BITMAPINFO*)&bh, DIB_RGB_COLORS, &bits, nullptr, 0);
    ReleaseDC(nullptr, dc);
    std::vector<uint32_t> px = trayIconPixels(connected, streaming);
    std::copy(px.begin(), px.end(), (uint32_t*)bits);
    HBITMAP mask = CreateBitmap(S, S, 1, 1, nullptr);
    ICONINFO ii{TRUE, 0, 0, mask, color};
    HICON icon = CreateIconIndirect(&ii);
    DeleteObject(color);
    DeleteObject(mask);
    return icon;
}

NOTIFYICONDATAW tray{};
HICON icons[2][2];  // [connected][streaming], drawn once
UINT taskbarCreated;

void updateTray(bool add) {
    UiState u = uiState();
    HICON& icon = icons[u.connected][u.streaming];
    if (!icon) icon = makeIcon(u.connected, u.streaming);
    tray.hIcon = icon;
    wcsncpy_s(tray.szTip, widen(trayTooltip(u)).c_str(), _TRUNCATE);
    Shell_NotifyIconW(add ? NIM_ADD : NIM_MODIFY, &tray);
}

// ------------------------------------------------------------------ zoom and focus window

// A small window with zoom and manual focus sliders, kept open while the user watches the webcam
// picture in their app.
struct SliderControls {
    HWND label, track, value;
};
HWND adjustWindow;
SliderControls zoomControls, focusControls;
AdjustModel adjust;
HFONT uiFont;

int trackPos(const SliderControls& c) { return (int)SendMessageW(c.track, TBM_GETPOS, 0, 0); }

void syncSlider(SliderControls& c, const SliderView& v) {
    for (HWND h : {c.label, c.track, c.value}) EnableWindow(h, v.enabled);
    if (!v.update) return;
    if (trackPos(c) != v.pos) SendMessageW(c.track, TBM_SETPOS, TRUE, v.pos);
    SetWindowTextW(c.value, widen(v.text).c_str());
}

void syncAdjustWindow() {
    if (!adjustWindow) return;
    syncSlider(zoomControls, adjust.zoom(trackPos(zoomControls)));
    syncSlider(focusControls, adjust.focus());
}

LRESULT CALLBACK adjustProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_HSCROLL) {
        bool zoom = (HWND)lp == zoomControls.track;
        SliderControls& c = zoom ? zoomControls : focusControls;
        if (auto text = adjust.moved(zoom, trackPos(c))) SetWindowTextW(c.value, widen(*text).c_str());
        return 0;
    }
    if (msg == WM_CTLCOLORSTATIC) {  // labels and sliders on the window's background
        SetBkColor((HDC)wp, GetSysColor(COLOR_WINDOW));
        SetTextColor((HDC)wp, GetSysColor(IsWindowEnabled((HWND)lp) ? COLOR_WINDOWTEXT : COLOR_GRAYTEXT));
        return (LRESULT)GetSysColorBrush(COLOR_WINDOW);
    }
    if (msg == WM_ACTIVATE) {
        bool active = LOWORD(wp) != WA_INACTIVE;
        adjust.activated(active);
        if (!active) syncAdjustWindow();  // show changes made on the phone meanwhile
    }
    if (msg == WM_DESTROY) {
        adjustWindow = nullptr;
        adjust.reset();
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

// Opens the window near `at` (the tray menu's position), or brings it forward, with the focus or zoom
// slider taking keyboard input.
void showAdjustWindow(POINT at, bool focusFirst) {
    if (!adjustWindow) {
        static bool registered = false;
        HINSTANCE inst = GetModuleHandleW(nullptr);
        if (!registered) {
            registered = true;
            INITCOMMONCONTROLSEX icc{sizeof(icc), ICC_BAR_CLASSES};
            InitCommonControlsEx(&icc);
            NONCLIENTMETRICSW ncm{sizeof(ncm)};
            SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, sizeof(ncm), &ncm, 0);
            uiFont = CreateFontIndirectW(&ncm.lfMessageFont);
            WNDCLASSW wc{};
            wc.lpfnWndProc = adjustProc;
            wc.hInstance = inst;
            wc.hCursor = LoadCursor(nullptr, IDC_ARROW);
            wc.hbrBackground = GetSysColorBrush(COLOR_WINDOW);
            wc.lpszClassName = L"SpareEyeAdjust";
            RegisterClassW(&wc);
        }
        const DWORD style = WS_POPUP | WS_CAPTION | WS_SYSMENU, exStyle = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        RECT r{0, 0, 400, 92};
        AdjustWindowRectEx(&r, style, FALSE, exStyle);
        int w = r.right - r.left, h = r.bottom - r.top;
        MONITORINFO mi{sizeof(mi)};
        GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mi);
        int x = std::clamp((int)at.x - w, (int)mi.rcWork.left, (int)mi.rcWork.right - w);
        int y = std::clamp((int)at.y - h - 8, (int)mi.rcWork.top, (int)mi.rcWork.bottom - h);
        adjust.reset();
        adjustWindow = CreateWindowExW(exStyle, L"SpareEyeAdjust", L"Zoom and focus", style, x, y, w, h, nullptr,
                                       nullptr, inst, nullptr);
        // label | slider | value, one row each
        auto row = [&](SliderControls& c, const wchar_t* label, int top) {
            c.label = CreateWindowW(L"STATIC", label, WS_CHILD | WS_VISIBLE, 12, top + 7, 52, 20, adjustWindow,
                                    nullptr, inst, nullptr);
            c.track = CreateWindowW(TRACKBAR_CLASSW, L"", WS_CHILD | WS_VISIBLE | WS_TABSTOP | TBS_HORZ | TBS_NOTICKS,
                                    64, top, 264, 30, adjustWindow, nullptr, inst, nullptr);
            c.value = CreateWindowW(L"STATIC", L"", WS_CHILD | WS_VISIBLE | SS_RIGHT, 328, top + 7, 60, 20,
                                    adjustWindow, nullptr, inst, nullptr);
            for (HWND h : {c.label, c.value}) SendMessageW(h, WM_SETFONT, (WPARAM)uiFont, TRUE);
            SendMessageW(c.track, TBM_SETRANGE, TRUE, MAKELPARAM(0, 100));
            SendMessageW(c.track, TBM_SETPAGESIZE, 0, 5);
        };
        row(zoomControls, L"Zoom", 12);
        row(focusControls, L"Focus", 50);
        syncAdjustWindow();
        ShowWindow(adjustWindow, SW_SHOW);
    }
    SetForegroundWindow(adjustWindow);
    SetFocus(focusFirst ? focusControls.track : zoomControls.track);
}

// ------------------------------------------------------------------ tray menu

// Adds `items` to `m`; command ids are 1 + the item's index in `chosen`.
void appendItems(HMENU m, const std::vector<MenuItem>& items, std::vector<const MenuItem*>& chosen) {
    for (const MenuItem& it : items) {
        std::wstring label = widen(it.label);
        UINT grayed = it.enabled ? 0 : MF_GRAYED;
        switch (it.kind) {
        case MenuItem::Kind::Separator:
            AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
            break;
        case MenuItem::Kind::Info:
            AppendMenuW(m, MF_STRING | MF_GRAYED, 0, label.c_str());
            break;
        case MenuItem::Kind::Submenu: {
            HMENU sub = CreatePopupMenu();
            appendItems(sub, it.items, chosen);
            AppendMenuW(m, MF_POPUP | grayed, (UINT_PTR)sub, label.c_str());
            break;
        }
        case MenuItem::Kind::Item: {
            chosen.push_back(&it);
            UINT id = (UINT)chosen.size();
            AppendMenuW(m, MF_STRING | (it.checked ? MF_CHECKED : 0) | grayed, id, label.c_str());
            if (it.radio) {
                MENUITEMINFOW mi{sizeof(mi)};
                mi.fMask = MIIM_FTYPE;
                mi.fType = MFT_RADIOCHECK;
                SetMenuItemInfoW(m, id, FALSE, &mi);
            }
            break;
        }
        }
    }
}

void showMenu(HWND hwnd) {
    MenuItem model = trayMenu("Start with Windows", autostartEnabled());
    std::vector<const MenuItem*> chosen;
    HMENU m = CreatePopupMenu();
    appendItems(m, model.items, chosen);
    POINT pt;
    GetCursorPos(&pt);
    SetForegroundWindow(hwnd);
    int cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, nullptr);
    DestroyMenu(m);  // and its submenus
    if (cmd < 1 || cmd > (int)chosen.size()) return;
    switch (choose(*chosen[cmd - 1])) {
    case UiAction::ShowAdjust: showAdjustWindow(pt, false); break;
    case UiAction::ShowAdjustFocus: showAdjustWindow(pt, true); break;
    case UiAction::ToggleAutostart: setAutostart(!autostartEnabled()); break;
    case UiAction::OpenLog: ShellExecuteW(nullptr, L"open", logPath.c_str(), nullptr, nullptr, SW_SHOWNORMAL); break;
    case UiAction::Quit: DestroyWindow(hwnd); break;
    case UiAction::None: break;
    }
}

LRESULT CALLBACK wndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_APP_STATUS) {
        updateTray(false);
        syncAdjustWindow();
        return 0;
    }
    if (msg == WM_APP_TRAY) {
        if (LOWORD(lp) == WM_RBUTTONUP || LOWORD(lp) == WM_LBUTTONUP) showMenu(hwnd);
        return 0;
    }
    if (msg == taskbarCreated) {  // Explorer restarted: put the icon back
        updateTray(true);
        return 0;
    }
    if (msg == WM_DESTROY) {
        Shell_NotifyIconW(NIM_DELETE, &tray);
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

}  // namespace
}  // namespace spareeye

using namespace spareeye;

int WINAPI wWinMain(HINSTANCE inst, HINSTANCE, PWSTR, int) {
    wchar_t path[MAX_PATH];
    GetModuleFileNameW(nullptr, path, MAX_PATH);
    exePath = path;

    // Command-line uses: "--apply-names <url-encoded name>" (elevated, from this app) and
    // "--autostart on|off" (from install.cmd / uninstall.cmd).
    int argc = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    std::wstring option = argc == 3 ? argv[1] : L"", value = argc == 3 ? argv[2] : L"";
    LocalFree(argv);
    if (option == L"--apply-names") return value.empty() ? 1 : applyNamesElevated(urlDecode(narrow(value)));
    if (option == L"--autostart") {
        setAutostart(value == L"on");
        return 0;
    }

    CreateMutexW(nullptr, TRUE, L"Local\\SpareEyeTray");
    if (GetLastError() == ERROR_ALREADY_EXISTS) return 0;  // already running

    std::string missing = startCore(exePath.parent_path());
    if (!missing.empty()) {
        MessageBoxA(nullptr, (missing + ".exe not found. Put it next to spareeye.exe or on PATH.").c_str(), "SpareEye",
                    MB_ICONERROR);
        return 1;
    }

    WNDCLASSW wc{};
    wc.lpfnWndProc = wndProc;
    wc.hInstance = inst;
    wc.lpszClassName = L"SpareEyeTray";
    RegisterClassW(&wc);
    // a hidden top-level window (not message-only) so it receives the TaskbarCreated broadcast
    window = CreateWindowW(wc.lpszClassName, L"SpareEye", WS_OVERLAPPED, 0, 0, 0, 0, nullptr, nullptr, inst, nullptr);
    taskbarCreated = RegisterWindowMessageW(L"TaskbarCreated");
    tray.cbSize = sizeof(tray);
    tray.hWnd = window;
    tray.uID = 1;
    tray.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
    tray.uCallbackMessage = WM_APP_TRAY;
    updateTray(true);

    onStateChanged = [] { PostMessageW(window, WM_APP_STATUS, 0, 0); };
    startWorkers();

    MSG msg;
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        if (msg.message == WM_KEYDOWN && msg.wParam == VK_ESCAPE && adjustWindow &&
            (msg.hwnd == adjustWindow || IsChild(adjustWindow, msg.hwnd))) {
            DestroyWindow(adjustWindow);
            continue;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    logf("SpareEye quit");
    return 0;  // closing the sockets makes the phone stop streaming
}
