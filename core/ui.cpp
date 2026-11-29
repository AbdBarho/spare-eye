// What the tray shows: tooltip, icon, menu and the zoom and focus sliders. Each platform draws them.

#include <cmath>
#include <cstdio>

#include "internal.h"

namespace spareeye {

std::string trayTooltip(const UiState& u) { return "SpareEye\nCamera: " + u.camera + "\nMic: " + u.mic; }

std::vector<uint32_t> trayIconPixels(bool connected, bool streaming) {
    const int S = TRAY_ICON_SIZE;
    std::vector<uint32_t> px(S * S, 0);
    for (int y = 0; y < S; ++y)
        for (int x = 0; x < S; ++x) {
            bool body = x >= 2 && x <= 21 && y >= 8 && y <= 23 && !((x == 2 || x == 21) && (y == 8 || y == 23));
            bool lens = x >= 22 && x <= 29 && y >= 12 - (x - 22) / 2 && y <= 19 + (x - 22) / 2;
            bool dot = streaming && (x - 11.5) * (x - 11.5) + (y - 15.5) * (y - 15.5) <= 20;
            if (dot) px[y * S + x] = 0xFFE53935;
            else if (body || lens) px[y * S + x] = connected ? 0xFFF2F2F2 : 0xFF8A8A8A;
        }
    return px;
}

// ------------------------------------------------------------------ text

int zoomFor(int maxZoom, int pos) { return (int)std::lround(10 * std::pow(maxZoom / 10.0, pos / 100.0)); }

int zoomPos(int maxZoom, int zoom) {
    return maxZoom <= 10 ? 0 : (int)std::lround(100 * std::log(zoom / 10.0) / std::log(maxZoom / 10.0));
}

std::string zoomText(int zoom) { return std::to_string(zoom / 10) + "." + std::to_string(zoom % 10) + "×"; }

std::string distanceText(float minFocus, int pos) {
    float d = minFocus * pos * pos / 10000.f;
    if (d < 0.05f) return "∞";
    float m = 1 / d;
    char buf[32];
    if (m >= 1) std::snprintf(buf, sizeof(buf), "%.1f m", m);
    else std::snprintf(buf, sizeof(buf), "%d cm", (int)std::lround(m * 100));
    return buf;
}

std::string sizeLabel(int w, int h) {
    std::string shape = w * 9 == h * 16 ? "16:9" : w * 3 == h * 4 ? "4:3" : w * 2 == h * 3 ? "3:2" : "";
    std::string name = shape != "16:9" ? "" : h == 2160 ? "4K" : h == 1080 ? "1080p" : h == 720 ? "720p" : "";
    std::string extra = name.empty() ? shape : shape.empty() ? name : name + ", " + shape;
    return std::to_string(w) + " × " + std::to_string(h) + (extra.empty() ? "" : "  (" + extra + ")");
}

// ------------------------------------------------------------------ menu

static MenuItem info(const std::string& label) {
    MenuItem m;
    m.kind = MenuItem::Kind::Info;
    m.label = label;
    m.enabled = false;
    return m;
}

static MenuItem separator() {
    MenuItem m;
    m.kind = MenuItem::Kind::Separator;
    return m;
}

static MenuItem submenu(const std::string& label, bool enabled) {
    MenuItem m;
    m.kind = MenuItem::Kind::Submenu;
    m.label = label;
    m.enabled = enabled;
    return m;
}

static MenuItem item(const std::string& label, const std::string& command, bool checked, bool enabled = true) {
    MenuItem m;
    m.label = label;
    m.command = command;
    m.checked = checked;
    m.enabled = enabled;
    return m;
}

static MenuItem choice(const std::string& label, const std::string& command, bool checked, bool enabled = true) {
    MenuItem m = item(label, command, checked, enabled);
    m.radio = true;
    return m;
}

static MenuItem action(const std::string& label, UiAction a, bool checked = false, bool enabled = true) {
    MenuItem m = item(label, "", checked, enabled);
    m.action = a;
    return m;
}

// "set key=0" when `on`, else "set key=1"
static std::string toggle(const char* key, bool on) { return std::string("set ") + key + "=" + (on ? "0" : "1"); }

MenuItem trayMenu(const std::string& autostartLabel, bool autostartOn) {
    UiState u = uiState();
    PhoneSettings p = phoneState().first;
    MenuItem root = submenu("", true);
    auto& m = root.items;
    m.push_back(info(u.connected ? "Phone: connected" : "Phone: not connected"));
    m.push_back(info("Camera: " + u.camera));
    m.push_back(info("Mic: " + u.mic));
    m.push_back(separator());

    // The phone's settings, laid out like the phone app.
    MenuItem cam = submenu("Camera", u.connected);
    bool on = p.camOn;
    cam.items.push_back(item("On", toggle("camon", on), on));
    cam.items.push_back(separator());
    MenuItem lens = submenu("Lens", on);
    lens.items.push_back(choice("Back", "set cam=0", p.cam == 0));
    lens.items.push_back(choice("Front", "set cam=1", p.cam == 1));
    cam.items.push_back(lens);
    MenuItem rot = submenu("Rotation", on);
    for (int r : {0, 90, 180, 270})
        rot.items.push_back(choice(std::to_string(r) + "°", "set rotate=" + std::to_string(r), p.rotate == r));
    cam.items.push_back(rot);
    cam.items.push_back(item("Mirror", toggle("mirror", p.mirror), p.mirror, on));
    const Mode* current = nullptr;
    MenuItem res = submenu("Resolution", on && !p.modes.empty());
    for (const Mode& mode : p.modes) {
        bool sel = (mode.width & ~3) == p.width && (mode.height & ~3) == p.height;
        if (sel) current = &mode;
        res.items.push_back(choice(sizeLabel(mode.width, mode.height),
                                   "set w=" + std::to_string(mode.width) + " h=" + std::to_string(mode.height), sel));
    }
    cam.items.push_back(res);
    MenuItem rate = submenu("Frame rate", on && current);
    if (current)
        for (int f : current->fps)
            rate.items.push_back(choice(std::to_string(f) + " fps", "set fps=" + std::to_string(f), p.fps == f));
    cam.items.push_back(rate);

    cam.items.push_back(separator());
    cam.items.push_back(action("Zoom and focus...", UiAction::ShowAdjust, false, on && (p.maxZoom > 10 || p.hasMf)));
    MenuItem focus = submenu("Focus", on && p.hasAf);
    focus.items.push_back(choice("Auto", "set focus=auto", p.focus == "auto"));
    focus.items.push_back(choice("Locked", "set focus=lock", p.focus == "lock"));
    focus.items.push_back(choice("Manual", "set focus=manual", p.focus == "manual", p.hasMf));
    cam.items.push_back(focus);
    cam.items.push_back(item("Refocus", "refocus", false, on && p.hasAf && p.focus == "lock"));
    cam.items.push_back(item("Exposure lock", toggle("aelock", p.aeLock), p.aeLock, on && p.hasAeLock));
    cam.items.push_back(item("White balance lock", toggle("awblock", p.awbLock), p.awbLock, on && p.hasAwbLock));
    m.push_back(cam);

    MenuItem mic = submenu("Microphone", u.connected);
    mic.items.push_back(item("On", toggle("micon", p.micOn), p.micOn));
    mic.items.push_back(separator());
    MenuItem micMode = submenu("Mode", p.micOn);
    micMode.items.push_back(choice("Standard", "set micmode=standard", p.micMode == "standard"));
    micMode.items.push_back(choice("Raw", "set micmode=raw", p.micMode == "raw"));
    micMode.items.push_back(choice("Camcorder", "set micmode=camcorder", p.micMode == "camcorder"));
    mic.items.push_back(micMode);
    m.push_back(mic);

    MenuItem battery = submenu("Battery", u.connected);
    battery.items.push_back(item("Charge limit", toggle("chargelimit", p.chargeLimit), p.chargeLimit));
    MenuItem stop = submenu("Stop at", p.chargeLimit);
    for (int pct : {60, 70, 80})
        stop.items.push_back(choice(std::to_string(pct) + "%", "set chargestop=" + std::to_string(pct), p.chargeStop == pct));
    battery.items.push_back(stop);
    m.push_back(battery);
    m.push_back(separator());

    m.push_back(action(autostartLabel, UiAction::ToggleAutostart, autostartOn));
    m.push_back(action("Open log", UiAction::OpenLog));
    m.push_back(action("Quit", UiAction::Quit));
    return root;
}

UiAction choose(const MenuItem& item) {
    if (item.command.empty()) return item.action;
    sendToPhone(item.command);
    // the distance is what manual focus is for
    return item.command == "set focus=manual" ? UiAction::ShowAdjustFocus : item.action;
}

// ------------------------------------------------------------------ zoom and focus sliders

void AdjustModel::reset() {
    sentZoom = sentFocus = -1;
    active = userMoved = false;
}

void AdjustModel::activated(bool isActive) {
    active = isActive;
    if (!active) userMoved = false;
}

SliderView AdjustModel::view(int& sent, bool enabled, int pos, std::string text) {
    if (active && userMoved) return {enabled, false, pos, std::move(text)};
    sent = pos;
    return {enabled, true, pos, std::move(text)};
}

SliderView AdjustModel::zoom(int currentPos) {
    auto [p, connected] = phoneState();
    int pos = zoomFor(p.maxZoom, currentPos) == p.zoom ? currentPos : zoomPos(p.maxZoom, p.zoom);
    return view(sentZoom, connected && p.camOn && p.maxZoom > 10, pos, zoomText(p.zoom));
}

SliderView AdjustModel::focus() {
    auto [p, connected] = phoneState();
    return view(sentFocus, connected && p.camOn && p.hasMf && p.focus == "manual", p.focusPos,
                distanceText(p.minFocus, p.focusPos));
}

std::optional<std::string> AdjustModel::moved(bool zoom, int pos) {
    int& sent = zoom ? sentZoom : sentFocus;
    if (pos == sent) return std::nullopt;
    sent = pos;
    userMoved = true;
    PhoneSettings p = phoneState().first;
    if (zoom) {
        int z = zoomFor(p.maxZoom, pos);
        sendToPhone("set zoom=" + std::to_string(z));
        return zoomText(z);
    }
    sendToPhone("set focuspos=" + std::to_string(pos));
    return distanceText(p.minFocus, pos);
}

}  // namespace spareeye
