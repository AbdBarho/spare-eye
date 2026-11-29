// The phone's settings, the shared state, the log and the remembered webcam shape.

#include <algorithm>
#include <cctype>
#include <chrono>
#include <cstdarg>
#include <cstdio>
#include <ctime>
#include <fstream>
#include <map>
#include <sstream>
#include <thread>

#include "internal.h"

namespace spareeye {

namespace fs = std::filesystem;

std::mutex stateMutex;
bool phoneConnected = false;
PhoneSettings phone;
bool micInUse = false;
bool camStreaming = false, micStreaming = false;
std::string webcamError, micError;
Wake videoWake, audioWake;
std::function<void()> onStateChanged;

fs::path logPath;
fs::path statePath;
std::string adbPath, ffmpegPath;

PhoneSettings parseSettings(const std::string& line) {
    std::map<std::string, std::string> kv;
    std::istringstream in(line);
    std::string word;
    while (in >> word) {
        size_t eq = word.find('=');
        if (eq != std::string::npos) kv[word.substr(0, eq)] = word.substr(eq + 1);
    }
    auto num = [&](const char* k, int def) {
        try {
            return kv.count(k) ? std::stoi(kv[k]) : def;
        } catch (...) {
            return def;
        }
    };
    PhoneSettings d, s;
    s.camOn = num("camon", d.camOn) != 0;
    s.micOn = num("micon", d.micOn) != 0;
    s.cam = num("cam", d.cam);
    s.width = num("w", d.width) & ~3;  // the webcam needs multiples of 4
    s.height = num("h", d.height) & ~3;
    s.rotate = ((num("rotate", d.rotate) % 360) + 360) % 360 / 90 * 90;
    s.mirror = num("mirror", d.mirror) != 0;
    s.fps = num("fps", d.fps);
    s.zoom = num("zoom", d.zoom);
    if (kv.count("focus")) s.focus = kv["focus"];
    s.focusPos = num("focuspos", d.focusPos);
    s.aeLock = num("aelock", 0) != 0;
    s.awbLock = num("awblock", 0) != 0;
    if (kv.count("micmode")) s.micMode = kv["micmode"];
    s.chargeLimit = num("chargelimit", d.chargeLimit) != 0;
    s.chargeStop = num("chargestop", d.chargeStop);
    s.camError = urlDecode(kv["camerr"]);
    s.name = urlDecode(kv["name"]);
    // modes=1920x1080:15.24.30,1280x720:15.30
    std::istringstream modes(kv["modes"]);
    std::string m;
    while (std::getline(modes, m, ',')) {
        Mode mode{};
        char x, colon;
        std::istringstream in(m);
        if (!(in >> mode.width >> x >> mode.height >> colon) || x != 'x' || colon != ':') continue;
        for (int f; in >> f; in.ignore(1)) mode.fps.push_back(f);
        s.modes.push_back(mode);
    }
    s.hasAf = num("hasaf", 0) != 0;
    s.hasMf = num("hasmf", 0) != 0;
    s.hasAeLock = num("hasaelock", 0) != 0;
    s.hasAwbLock = num("hasawblock", 0) != 0;
    s.maxZoom = num("maxzoom", d.maxZoom);
    try {
        s.minFocus = kv.count("minfocus") ? std::stof(kv["minfocus"]) : 0;
    } catch (...) {
    }
    return s;
}

std::string describe(const PhoneSettings& s) {
    char buf[200];
    std::snprintf(buf, sizeof(buf), "camera %s, lens %d, %dx%d, rotate %d, mirror %d, mic %s%s%s",
                  s.camOn ? "on" : "off", s.cam, s.width, s.height, s.rotate, s.mirror, s.micOn ? "on" : "off",
                  s.camError.empty() ? "" : ", camera error: ", s.camError.c_str());
    return buf;
}

// ------------------------------------------------------------------ shared state

void publish() {
    videoWake.set();
    audioWake.set();
    if (onStateChanged) onStateChanged();
}

void setError(std::string& field, const std::string& text) {
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        if (field == text) return;
        field = text;
    }
    publish();
}

std::pair<PhoneSettings, bool> phoneState() {
    std::lock_guard<std::mutex> lock(stateMutex);
    return {phone, phoneConnected};
}

UiState uiState() {
    std::lock_guard<std::mutex> lock(stateMutex);
    const char* waiting = "Waiting for the phone";
    const char* off = "Off";
    UiState u{phoneConnected, camStreaming || micStreaming};
    if (!webcamError.empty()) u.camera = webcamError;
    else if (!phoneConnected) u.camera = waiting;
    else if (!phone.camOn) u.camera = off;
    else if (!phone.camError.empty()) u.camera = "Phone: " + phone.camError;
    else if (camStreaming)
        u.camera = std::string("In use (") + (phone.cam == 0 ? "back" : "front") + ", " +
                   std::to_string(phone.outWidth()) + "x" + std::to_string(phone.outHeight()) + ")";
    else u.camera = "Ready, not in use";
    if (!micError.empty()) u.mic = micError;
    else if (!phoneConnected) u.mic = waiting;
    else if (!phone.micOn) u.mic = off;
    else u.mic = micStreaming ? "In use" : "Ready, not in use";
    return u;
}

int backoffMs(int failures) { return std::min(30000, 1000 << std::clamp(failures - 1, 0, 5)); }

// ------------------------------------------------------------------ text and log

std::string urlDecode(const std::string& v) {
    std::string out;
    for (size_t i = 0; i < v.size(); ++i) {
        if (v[i] == '+') out += ' ';
        else if (v[i] == '%' && i + 2 < v.size()) {
            out += (char)std::stoi(v.substr(i + 1, 2), nullptr, 16);
            i += 2;
        } else out += v[i];
    }
    return out;
}

std::string urlEncode(const std::string& v) {
    std::string out;
    char hex[4];
    for (unsigned char c : v) {
        if (std::isalnum(c) || c == '-' || c == '_' || c == '.') out += (char)c;
        else {
            std::snprintf(hex, sizeof(hex), "%%%02X", c);
            out += hex;
        }
    }
    return out;
}

std::string webcamName(const std::string& phoneName) { return phoneName + " Camera"; }
std::string micName(const std::string& phoneName) { return phoneName + " Mic"; }

std::mutex logMutex;
void logf(const char* fmt, ...) {
    char text[1024];
    va_list ap;
    va_start(ap, fmt);
    std::vsnprintf(text, sizeof(text), fmt, ap);
    va_end(ap);
    std::lock_guard<std::mutex> lock(logMutex);
    std::ofstream f(logPath, std::ios::app);
    if (!f) return;
    std::time_t now = std::time(nullptr);
    char stamp[32];
    std::strftime(stamp, sizeof(stamp), "%Y-%m-%d %H:%M:%S", std::localtime(&now));  // logMutex guards localtime
    f << stamp << " " << text << "\n";
}

// Remembered so the webcam has the right shape before the phone is connected.
void saveShape(const PhoneSettings& s) {
    std::ofstream(statePath) << s.width << " " << s.height << " " << s.rotate << "\n";
}

static void loadShape(PhoneSettings& s) {
    std::ifstream in(statePath);
    int w, h, r;
    if (in >> w >> h >> r && w > 0 && h > 0) {
        s.width = w;
        s.height = h;
        s.rotate = r;
    }
}

std::string startCore(const fs::path& dataDir) {
    logPath = dataDir / "spareeye.log";
    statePath = dataDir / "spareeye.state";
    std::error_code ec;
    if (fs::file_size(logPath, ec) > 1024 * 1024 && !ec) fs::remove(logPath, ec);
    logf("SpareEye started");
    loadShape(phone);
    netInit();
    adbPath = findTool("adb");
    ffmpegPath = findTool("ffmpeg");
    return adbPath.empty() ? "adb" : ffmpegPath.empty() ? "ffmpeg" : "";
}

void startWorkers() {
    std::thread(controlWorker).detach();
    std::thread(videoWorker).detach();
    std::thread(audioWorker).detach();
}

}  // namespace spareeye
