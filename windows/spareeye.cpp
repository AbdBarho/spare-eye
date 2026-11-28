// SpareEye for Windows: a tray app that turns the SpareEye Android app into a webcam and a
// microphone (through VB-Cable), over USB via adb. All settings live on the phone; this app follows them.

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#define _CRT_SECURE_NO_WARNINGS
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <shellapi.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <audiopolicy.h>
#include <functiondiscoverykeys_devpkey.h>
#include <wrl/client.h>

#include <algorithm>
#include <chrono>
#include <cstdarg>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <map>
#include <mutex>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

#include "softcam.h"

#pragma comment(lib, "ws2_32.lib")
#pragma comment(lib, "ole32.lib")
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")
#pragma comment(lib, "shell32.lib")
#pragma comment(lib, "advapi32.lib")
#pragma comment(lib, "softcam.lib")

namespace {

using Microsoft::WRL::ComPtr;
namespace fs = std::filesystem;

constexpr int VIDEO_PORT = 27183;
constexpr int AUDIO_PORT = 27184;
constexpr int CONTROL_PORT = 27185;
constexpr int AUDIO_RATE = 48000;
constexpr int AUDIO_BUFFER_MS = 20;
const wchar_t CABLE_INPUT[] = L"CABLE Input";              // VB-Cable's playback endpoint
const wchar_t CABLE_ADAPTER[] = L"VB-Audio Virtual Cable"; // its adapter; kept when endpoints are renamed
const wchar_t RUN_KEY[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const wchar_t RUN_VALUE[] = L"SpareEye";

constexpr UINT WM_APP_STATUS = WM_APP + 1;
constexpr UINT WM_APP_TRAY = WM_APP + 2;

fs::path exePath, logPath, statePath;
std::string adbPath, ffmpegPath;
HANDLE childJob;
HWND window;

// ------------------------------------------------------------------ shared state

struct PhoneSettings {
    bool camOn = true, micOn = true, mirror = false;
    int cam = 0, width = 1920, height = 1080, rotate = 0;
    std::string camError;  // why the phone cannot run the camera, if it cannot
    std::string name;      // the phone's own name (UTF-8), e.g. "Xperia X Compact"
    bool portrait() const { return rotate % 180 != 0; }
    int outWidth() const { return portrait() ? height : width; }
    int outHeight() const { return portrait() ? width : height; }
};

// Guarded by stateMutex. Workers publish facts here; the tray describes them.
std::mutex stateMutex;
bool phoneConnected = false;
PhoneSettings phone;         // last settings received from the phone (last known shape when disconnected)
bool micInUse = false;       // some app on the PC is recording from the mic
bool camStreaming = false, micStreaming = false;
std::string webcamError, micError;  // problems on the PC side

// Auto-reset events set on every change of the shared state; each worker waits on its own.
HANDLE videoWake = CreateEventW(nullptr, FALSE, FALSE, nullptr);
HANDLE audioWake = CreateEventW(nullptr, FALSE, FALSE, nullptr);

void publish() {
    SetEvent(videoWake);
    SetEvent(audioWake);
    if (window) PostMessageW(window, WM_APP_STATUS, 0, 0);
}

template <class F> void update(F change) {
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        change();
    }
    publish();
}

struct UiState {
    bool connected, streaming;
    std::string camera, mic;
};

UiState uiState() {
    std::lock_guard<std::mutex> lock(stateMutex);
    const char* waiting = "Waiting for the phone";
    const char* off = "Off (switch it on in the phone app)";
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

// Sets a PC-side error text, publishing only a real change (workers wake on every publish).
void setError(std::string& field, const std::string& text) {
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        if (field == text) return;
        field = text;
    }
    publish();
}

// How long to wait after `failures` failed attempts in a row: 1, 2, 4 ... 30 s.
DWORD backoffMs(int failures) { return std::min<DWORD>(30000, 1000u << std::clamp(failures - 1, 0, 5)); }

// ------------------------------------------------------------------ text and log

std::wstring widen(const std::string& s) {
    int n = MultiByteToWideChar(CP_UTF8, 0, s.c_str(), (int)s.size(), nullptr, 0);
    std::wstring w(n, L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.c_str(), (int)s.size(), w.data(), n);
    return w;
}

std::string narrow(const std::wstring& w) {
    int n = WideCharToMultiByte(CP_UTF8, 0, w.c_str(), (int)w.size(), nullptr, 0, nullptr, nullptr);
    std::string s(n, '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.c_str(), (int)w.size(), s.data(), n, nullptr, nullptr);
    return s;
}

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
        if (isalnum(c) || c == '-' || c == '_' || c == '.') out += (char)c;
        else {
            std::snprintf(hex, sizeof(hex), "%%%02X", c);
            out += hex;
        }
    }
    return out;
}

std::mutex logMutex;
void logf(const char* fmt, ...) {
    std::lock_guard<std::mutex> lock(logMutex);
    FILE* f = _wfopen(logPath.c_str(), L"a");
    if (!f) return;
    SYSTEMTIME t;
    GetLocalTime(&t);
    std::fprintf(f, "%04d-%02d-%02d %02d:%02d:%02d ", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    va_list ap;
    va_start(ap, fmt);
    std::vfprintf(f, fmt, ap);
    va_end(ap);
    std::fprintf(f, "\n");
    std::fclose(f);
}

void trimLog() {
    std::error_code ec;
    if (fs::file_size(logPath, ec) > 1024 * 1024 && !ec) fs::remove(logPath, ec);
}

// Remembered so the webcam has the right shape before the phone is connected.
void saveShape(const PhoneSettings& s) {
    std::ofstream(statePath) << s.width << " " << s.height << " " << s.rotate << "\n";
}

void loadShape(PhoneSettings& s) {
    std::ifstream in(statePath);
    int w, h, r;
    if (in >> w >> h >> r && w > 0 && h > 0) {
        s.width = w;
        s.height = h;
        s.rotate = r;
    }
}

// ------------------------------------------------------------------ processes

std::string findTool(const char* exe) {  // the app's own folder first, then PATH
    char buf[MAX_PATH];
    return SearchPathA(nullptr, exe, nullptr, MAX_PATH, buf, nullptr) ? buf : "";
}

// Starts a child process in the job (so it dies with this app). With `si`, it inherits its std handles.
HANDLE spawn(std::string cmd, STARTUPINFOA* si = nullptr) {
    STARTUPINFOA plain{sizeof(plain)};
    PROCESS_INFORMATION pi{};
    if (!CreateProcessA(nullptr, cmd.data(), nullptr, nullptr, si != nullptr, CREATE_NO_WINDOW | CREATE_SUSPENDED,
                        nullptr, nullptr, si ? si : &plain, &pi))
        return nullptr;
    AssignProcessToJobObject(childJob, pi.hProcess);
    ResumeThread(pi.hThread);
    CloseHandle(pi.hThread);
    return pi.hProcess;
}

DWORD waitExit(HANDLE process) {
    WaitForSingleObject(process, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(process, &code);
    CloseHandle(process);
    return code;
}

int run(const std::string& cmd) {
    HANDLE p = spawn(cmd);
    return p ? (int)waitExit(p) : -1;
}

std::string adb(const std::string& args) { return "\"" + adbPath + "\" " + args; }

// Blocks until the phone is attached, forwards the ports and starts the app's service (a no-op if it runs).
void preparePhone() {
    run(adb("wait-for-device"));
    for (int port : {VIDEO_PORT, AUDIO_PORT, CONTROL_PORT})
        run(adb("forward tcp:" + std::to_string(port) + " tcp:" + std::to_string(port)));
    run(adb("shell am startservice -n local.spareeye/.StreamService"));
}

// ------------------------------------------------------------------ sockets

SOCKET connectPhone(int port) {
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return s;
    sockaddr_in a{};
    a.sin_family = AF_INET;
    a.sin_port = htons((u_short)port);
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    BOOL one = TRUE;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char*)&one, sizeof(one));
    if (connect(s, (sockaddr*)&a, sizeof(a)) != 0) {
        closesocket(s);
        return INVALID_SOCKET;
    }
    return s;
}

// Reads one '\n'-terminated line; whatever follows it stays in `buf`.
bool recvLine(SOCKET s, std::string& buf, std::string& line) {
    size_t nl;
    while ((nl = buf.find('\n')) == std::string::npos) {
        char chunk[1024];
        int n = recv(s, chunk, sizeof(chunk), 0);
        if (n <= 0) return false;
        buf.append(chunk, n);
    }
    line = buf.substr(0, nl);
    buf.erase(0, nl + 1);
    return true;
}

// ------------------------------------------------------------------ control

// Reads the phone's "key=value" words (from a "settings ..." or "video ..." line).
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
    s.camError = urlDecode(kv["camerr"]);
    s.name = urlDecode(kv["name"]);
    return s;
}

std::string describe(const PhoneSettings& s) {
    char buf[200];
    std::snprintf(buf, sizeof(buf), "camera %s, lens %d, %dx%d, rotate %d, mirror %d, mic %s%s%s",
                  s.camOn ? "on" : "off", s.cam, s.width, s.height, s.rotate, s.mirror, s.micOn ? "on" : "off",
                  s.camError.empty() ? "" : ", camera error: ", s.camError.c_str());
    return buf;
}

void applyDeviceNames(std::string phoneName);

void applySettingsLine(const std::string& line) {
    PhoneSettings s = parseSettings(line), prev;
    bool wasConnected;
    update([&] {
        prev = phone;
        wasConnected = phoneConnected;
        phone = s;
        phoneConnected = true;
    });
    if (!wasConnected || describe(prev) != describe(s)) logf("phone settings: %s", describe(s).c_str());
    if (prev.width != s.width || prev.height != s.height || prev.rotate != s.rotate) saveShape(s);
    if (!s.name.empty() && (!wasConnected || prev.name != s.name)) std::thread(applyDeviceNames, s.name).detach();
}

void controlWorker() {
    int failures = 0;
    for (;;) {
        preparePhone();
        SOCKET s = connectPhone(CONTROL_PORT);
        bool gotSettings = false;
        if (s != INVALID_SOCKET) {
            std::string buf, line;
            while (recvLine(s, buf, line)) {
                if (line.rfind("settings ", 0) != 0) continue;
                if (!gotSettings) logf("phone connected");
                gotSettings = true;
                applySettingsLine(line);
            }
            closesocket(s);
        }
        bool wasConnected;
        update([&] {
            wasConnected = phoneConnected;
            phoneConnected = false;
        });
        if (wasConnected) logf("phone disconnected");
        failures = gotSettings ? 0 : failures + 1;
        if (failures) Sleep(backoffMs(failures));  // the phone is attached but the app does not answer yet
    }
}

// ------------------------------------------------------------------ video

std::string ffmpegCommand(const PhoneSettings& s) {
    // rotation and mirror as one transform: transpose with flip, or a flip alone
    static const char* const transforms[4][2] = {
        {"", "hflip,"},
        {"transpose=clock,", "transpose=cclock_flip,"},
        {"hflip,vflip,", "vflip,"},
        {"transpose=cclock,", "transpose=clock_flip,"},
    };
    std::string vf = std::string(transforms[s.rotate / 90][s.mirror]) + "scale=" + std::to_string(s.outWidth()) +
                     ":" + std::to_string(s.outHeight()) + ",format=bgr24";
    // One decoder thread adds no delay. Above 1080p a single thread cannot keep up with 30 fps
    // (measured ~36 fps max for 4K), so use two, at the cost of one frame of delay.
    std::string threads = (long long)s.width * s.height > 1920LL * 1088 ? "2" : "1";
    // No "-fflags nobuffer": it drops the packets read while probing, which hold the stream's only
    // keyframe, so nothing would decode until the next one.
    return "\"" + ffmpegPath + "\" -hide_banner -loglevel fatal -nostdin"
           " -flags low_delay -probesize 32 -analyzeduration 0 -threads " + threads +
           " -f h264 -i pipe:0 -vf " + vf + " -fps_mode passthrough -f rawvideo pipe:1";
}

bool readExact(HANDLE h, uint8_t* dst, size_t n) {
    while (n) {
        DWORD got = 0;
        if (!ReadFile(h, dst, (DWORD)n, &got, nullptr) || got == 0) return false;
        dst += got;
        n -= got;
    }
    return true;
}

enum class Session { Ended, Failed, Reshape };

// Streams the phone's video into the webcam until the app closes the webcam or the phone ends
// the stream (it does when the stream's settings change).
Session videoSession(scCamera cam, std::vector<uint8_t>& frame, int camW, int camH) {
    SOCKET s = connectPhone(VIDEO_PORT);
    if (s == INVALID_SOCKET) return Session::Failed;
    std::string data, line;
    if (!recvLine(s, data, line) || line.rfind("video ", 0) != 0) {
        closesocket(s);
        return Session::Failed;
    }
    PhoneSettings v = parseSettings(line);  // what this stream is
    if (v.outWidth() != camW || v.outHeight() != camH) {  // settings changed just now: take the stream's shape
        closesocket(s);
        update([&] {
            phone.width = v.width;
            phone.height = v.height;
            phone.rotate = v.rotate;
        });
        return Session::Reshape;
    }

    SECURITY_ATTRIBUTES sa{sizeof(sa), nullptr, TRUE};
    HANDLE inR, inW, outR, outW;
    CreatePipe(&inR, &inW, &sa, 1 << 20);
    CreatePipe(&outR, &outW, &sa, (DWORD)frame.size());  // room for a whole frame
    SetHandleInformation(inW, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(outR, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOA si{sizeof(si)};
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = inR;
    si.hStdOutput = outW;
    si.hStdError = nullptr;  // -loglevel fatal; nothing to show in a tray app
    HANDLE ffmpeg = spawn(ffmpegCommand(v), &si);
    CloseHandle(inR);
    CloseHandle(outW);
    if (!ffmpeg) {
        logf("cannot start ffmpeg (%s)", ffmpegPath.c_str());
        closesocket(s);
        CloseHandle(inW);
        CloseHandle(outR);
        return Session::Failed;
    }

    std::thread feeder([s, inW, first = std::move(data)] {
        DWORD w;
        bool ok = first.empty() || WriteFile(inW, first.data(), (DWORD)first.size(), &w, nullptr);
        std::vector<char> buf(1 << 16);
        int n;
        while (ok && (n = recv(s, buf.data(), (int)buf.size(), 0)) > 0) ok = WriteFile(inW, buf.data(), n, &w, nullptr);
        CloseHandle(inW);
    });

    bool delivered = false;
    auto t0 = std::chrono::steady_clock::now();
    while (readExact(outR, frame.data(), frame.size())) {
        scSendFrame(cam, frame.data());
        if (!delivered) {
            delivered = true;
            long long ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
            logf("camera streaming %dx%d, first frame after %lld ms", camW, camH, ms);
            update([] { camStreaming = true; });
        }
        if (!scIsConnected(cam)) break;
    }

    shutdown(s, SD_BOTH);
    closesocket(s);
    TerminateProcess(ffmpeg, 0);
    feeder.join();
    waitExit(ffmpeg);
    CloseHandle(outR);
    if (delivered) update([] { camStreaming = false; });
    return delivered ? Session::Ended : Session::Failed;
}

void videoWorker() {
    scCamera cam = nullptr;
    int camW = 0, camH = 0, failures = 0;
    std::vector<uint8_t> frame;
    auto sendBlack = [&] {
        std::fill(frame.begin(), frame.end(), 0);
        scSendFrame(cam, frame.data());
    };
    for (;;) {
        PhoneSettings ps;
        bool want;
        {
            std::lock_guard<std::mutex> lock(stateMutex);
            ps = phone;
            want = phoneConnected && phone.camOn && phone.camError.empty();
        }
        // The webcam's shape follows the phone's resolution and rotation.
        if (!cam || camW != ps.outWidth() || camH != ps.outHeight()) {
            if (cam) scDeleteCamera(cam);
            camW = ps.outWidth();
            camH = ps.outHeight();
            cam = scCreateCamera(camW, camH, 0);
            if (!cam) {
                logf("ERROR: cannot create the virtual camera (is softcam.dll registered? run install.cmd)");
                setError(webcamError, "Error: webcam not registered (run install.cmd)");
                WaitForSingleObject(videoWake, 10000);
                continue;
            }
            setError(webcamError, "");
            logf("webcam shape %dx%d", camW, camH);
            frame.assign((size_t)camW * camH * 3, 0);
            sendBlack();
        }
        if (!want || !scIsConnected(cam)) {  // sleep until an app opens the webcam or the state changes
            HANDLE wake[] = {videoWake, (HANDLE)scGetConnectionEvent(cam)};
            WaitForMultipleObjects(2, wake, FALSE, INFINITE);
            failures = 0;
            continue;
        }
        logf("webcam opened by an application");
        Session r = videoSession(cam, frame, camW, camH);
        sendBlack();
        if (r == Session::Failed) {
            if (++failures == 1) logf("camera: no picture from the phone, retrying");
            WaitForSingleObject(videoWake, backoffMs(failures));
        } else {
            failures = 0;
        }
    }
}

// ------------------------------------------------------------------ audio devices

std::wstring deviceString(IMMDevice* dev, const PROPERTYKEY& key) {
    ComPtr<IPropertyStore> props;
    PROPVARIANT v;
    PropVariantInit(&v);
    std::wstring s;
    if (SUCCEEDED(dev->OpenPropertyStore(STGM_READ, &props)) && SUCCEEDED(props->GetValue(key, &v)) && v.vt == VT_LPWSTR)
        s = v.pwszVal;
    PropVariantClear(&v);
    return s;
}

// The first active endpoint whose `key` property contains `text`.
ComPtr<IMMDevice> findEndpoint(EDataFlow flow, const PROPERTYKEY& key, const wchar_t* text) {
    ComPtr<IMMDeviceEnumerator> en;
    ComPtr<IMMDeviceCollection> list;
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&en))) ||
        FAILED(en->EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE, &list)))
        return nullptr;
    UINT count = 0;
    list->GetCount(&count);
    for (UINT i = 0; i < count; ++i) {
        ComPtr<IMMDevice> dev;
        if (SUCCEEDED(list->Item(i, &dev)) && deviceString(dev.Get(), key).find(text) != std::wstring::npos) return dev;
    }
    return nullptr;
}

// VB-Cable's recording endpoint, the PC's mic (found by its adapter, so renaming it is fine).
ComPtr<IMMDevice> findMicEndpoint() { return findEndpoint(eCapture, PKEY_DeviceInterface_FriendlyName, CABLE_ADAPTER); }

// Wakes the audio worker when audio devices come or go (e.g. VB-Cable being installed).
class DeviceWatcher : public IMMNotificationClient {
public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (iid != __uuidof(IUnknown) && iid != __uuidof(IMMNotificationClient)) return *out = nullptr, E_NOINTERFACE;
        *out = this;
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return 1; }  // static lifetime
    ULONG STDMETHODCALLTYPE Release() override { return 1; }
    HRESULT STDMETHODCALLTYPE OnDeviceStateChanged(LPCWSTR, DWORD) override { return SetEvent(audioWake), S_OK; }
    HRESULT STDMETHODCALLTYPE OnDeviceAdded(LPCWSTR) override { return SetEvent(audioWake), S_OK; }
    HRESULT STDMETHODCALLTYPE OnDeviceRemoved(LPCWSTR) override { return SetEvent(audioWake), S_OK; }
    HRESULT STDMETHODCALLTYPE OnDefaultDeviceChanged(EDataFlow, ERole, LPCWSTR) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnPropertyValueChanged(LPCWSTR, const PROPERTYKEY) override { return S_OK; }
};

DeviceWatcher deviceWatcher;

// Windows reports each app recording from the mic as an audio session on its endpoint, with a state
// change when the app starts or stops recording. The phone's mic runs only while a session is active.
class MicWatcher : public IAudioSessionNotification, public IAudioSessionEvents {
    std::mutex m;
    std::vector<ComPtr<IAudioSessionControl>> sessions;
    ComPtr<IAudioSessionManager2> manager;

    void watch(IAudioSessionControl* c) {
        c->RegisterAudioSessionNotification(this);
        std::lock_guard<std::mutex> lock(m);
        sessions.emplace_back(c);
    }

    static std::string processName(IAudioSessionControl* c) {
        ComPtr<IAudioSessionControl2> c2;
        DWORD pid = 0;
        if (FAILED(c->QueryInterface(IID_PPV_ARGS(&c2))) || FAILED(c2->GetProcessId(&pid))) return "unknown";
        std::string name = "pid " + std::to_string(pid);
        if (HANDLE h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)) {
            wchar_t path[MAX_PATH];
            DWORD len = MAX_PATH;
            if (QueryFullProcessImageNameW(h, 0, path, &len)) name = narrow(fs::path(path).filename().wstring());
            CloseHandle(h);
        }
        return name;
    }

    // The recording sessions' processes, or "" when none records.
    std::string recorders() {
        std::lock_guard<std::mutex> lock(m);
        std::string users;
        for (auto& c : sessions) {
            AudioSessionState st;
            if (SUCCEEDED(c->GetState(&st)) && st == AudioSessionStateActive)
                users += (users.empty() ? "" : ", ") + processName(c.Get());
        }
        return users;
    }

    bool anyActive() {
        std::lock_guard<std::mutex> lock(m);
        for (auto& c : sessions) {
            AudioSessionState st;
            if (SUCCEEDED(c->GetState(&st)) && st == AudioSessionStateActive) return true;
        }
        return false;
    }

    void changed() {
        bool active = anyActive(), was;
        update([&] {
            was = micInUse;
            micInUse = active;
        });
        if (active && !was) logf("mic opened by %s", recorders().c_str());
        if (!active && was) logf("mic closed by all applications");
    }

public:
    // Starts watching the mic endpoint; false if it does not exist (VB-Cable missing).
    bool start() {
        if (manager) return true;
        ComPtr<IMMDevice> dev = findMicEndpoint();
        ComPtr<IAudioSessionManager2> mgr;
        if (!dev || FAILED(dev->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL, nullptr, &mgr))) return false;
        mgr->RegisterSessionNotification(this);
        ComPtr<IAudioSessionEnumerator> list;  // also required before session notifications are delivered
        if (SUCCEEDED(mgr->GetSessionEnumerator(&list))) {
            int count = 0;
            list->GetCount(&count);
            for (int i = 0; i < count; ++i) {
                ComPtr<IAudioSessionControl> c;
                if (SUCCEEDED(list->GetSession(i, &c))) watch(c.Get());
            }
        }
        manager = mgr;
        changed();
        return true;
    }

    // Drops sessions of apps that have closed. Not allowed inside a session callback, so the audio
    // thread calls it.
    void prune() {
        std::vector<ComPtr<IAudioSessionControl>> gone;
        {
            std::lock_guard<std::mutex> lock(m);
            auto expired = [](ComPtr<IAudioSessionControl>& c) {
                AudioSessionState st;
                return FAILED(c->GetState(&st)) || st == AudioSessionStateExpired;
            };
            auto split = std::stable_partition(sessions.begin(), sessions.end(), [&](auto& c) { return !expired(c); });
            gone.assign(split, sessions.end());
            sessions.erase(split, sessions.end());
        }
        for (auto& c : gone) c->UnregisterAudioSessionNotification(this);
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IAudioSessionNotification))
            *out = static_cast<IAudioSessionNotification*>(this);
        else if (iid == __uuidof(IAudioSessionEvents))
            *out = static_cast<IAudioSessionEvents*>(this);
        else
            return *out = nullptr, E_NOINTERFACE;
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return 1; }  // static lifetime
    ULONG STDMETHODCALLTYPE Release() override { return 1; }

    HRESULT STDMETHODCALLTYPE OnSessionCreated(IAudioSessionControl* c) override {
        watch(c);
        changed();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE OnStateChanged(AudioSessionState) override { return changed(), S_OK; }
    HRESULT STDMETHODCALLTYPE OnSessionDisconnected(AudioSessionDisconnectReason) override { return changed(), S_OK; }
    HRESULT STDMETHODCALLTYPE OnDisplayNameChanged(LPCWSTR, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnIconPathChanged(LPCWSTR, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnSimpleVolumeChanged(float, BOOL, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnChannelVolumeChanged(DWORD, float[], DWORD, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnGroupingParamChanged(LPCGUID, LPCGUID) override { return S_OK; }
};

MicWatcher micWatcher;

// ------------------------------------------------------------------ audio

bool micWanted() {
    std::lock_guard<std::mutex> lock(stateMutex);
    return phoneConnected && phone.micOn && micInUse;
}

// Plays the phone's mic into CABLE Input until no app records from the mic, it is switched off or
// the phone goes away. One thread: it wakes for phone data, for the device and for state changes.
// True if audio arrived.
bool audioSession() {
    SOCKET s = connectPhone(AUDIO_PORT);  // first, so the phone starts recording while WASAPI is set up
    if (s == INVALID_SOCKET) return false;
    ComPtr<IMMDevice> dev = findEndpoint(eRender, PKEY_Device_FriendlyName, CABLE_INPUT);
    ComPtr<IAudioClient> client;
    WAVEFORMATEX wf{WAVE_FORMAT_PCM, 1, AUDIO_RATE, AUDIO_RATE * 2, 2, 16, 0};
    REFERENCE_TIME period = 0;
    HRESULT hr = E_FAIL;
    if (dev && SUCCEEDED(dev->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, &client))) {
        client->GetDevicePeriod(&period, nullptr);
        hr = client->Initialize(AUDCLNT_SHAREMODE_SHARED,
                                AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                                    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                                period, 0, &wf, nullptr);
    }
    if (FAILED(hr)) {
        logf("ERROR: cannot open CABLE Input (0x%08lx)", (unsigned long)hr);
        closesocket(s);
        return false;
    }
    HANDLE deviceEv = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    WSAEVENT socketEv = WSACreateEvent();
    client->SetEventHandle(deviceEv);
    WSAEventSelect(s, socketEv, FD_READ | FD_CLOSE);  // also makes the socket non-blocking
    UINT32 bufFrames = 0;
    client->GetBufferSize(&bufFrames);
    ComPtr<IAudioRenderClient> render;
    client->GetService(IID_PPV_ARGS(&render));
    const UINT32 periodFrames = (UINT32)(period * AUDIO_RATE / 10000000);
    const size_t targetBytes = (size_t)AUDIO_RATE * AUDIO_BUFFER_MS / 1000 * 2;

    std::vector<char> q;  // received PCM not yet played (a few KB)
    bool open = true, received = false;
    client->Start();
    while (open && micWanted()) {
        HANDLE wake[] = {socketEv, deviceEv, audioWake};
        WaitForMultipleObjects(3, wake, FALSE, INFINITE);
        WSANETWORKEVENTS ne;
        WSAEnumNetworkEvents(s, socketEv, &ne);  // resets socketEv
        char chunk[4096];
        int n;
        while ((n = recv(s, chunk, sizeof(chunk), 0)) > 0) q.insert(q.end(), chunk, chunk + n);
        if (n == 0 || (n < 0 && WSAGetLastError() != WSAEWOULDBLOCK)) open = false;

        if (q.size() > targetBytes * 3)  // keep the delay bounded, dropping whole samples only
            q.erase(q.begin(), q.begin() + ((q.size() - targetBytes) & ~size_t(1)));
        UINT32 padding = 0;
        if (FAILED(client->GetCurrentPadding(&padding))) break;
        UINT32 frames = std::min<UINT32>(bufFrames - padding, (UINT32)(q.size() / 2));
        BYTE* p;
        if (frames > 0) {
            if (FAILED(render->GetBuffer(frames, &p))) break;
            std::copy(q.begin(), q.begin() + frames * 2, (char*)p);
            q.erase(q.begin(), q.begin() + frames * 2);
            render->ReleaseBuffer(frames, 0);
            if (!received) {
                received = true;
                logf("mic streaming");
                update([] { micStreaming = true; });
            }
        } else if (padding < periodFrames) {  // underrun: just enough silence to keep the device running
            UINT32 fill = periodFrames - padding;
            if (SUCCEEDED(render->GetBuffer(fill, &p))) render->ReleaseBuffer(fill, AUDCLNT_BUFFERFLAGS_SILENT);
        }
    }
    client->Stop();
    closesocket(s);
    WSACloseEvent(socketEv);
    CloseHandle(deviceEv);
    if (received) update([] { micStreaming = false; });
    return received;
}

void audioWorker() {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ComPtr<IMMDeviceEnumerator> en;
    if (SUCCEEDED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&en))))
        en->RegisterEndpointNotificationCallback(&deviceWatcher);
    int failures = 0;
    for (;;) {
        micWatcher.prune();
        bool cable = micWatcher.start();
        setError(micError, cable ? "" : "Error: VB-Cable not installed");
        if (!cable || !micWanted()) {
            WaitForSingleObject(audioWake, INFINITE);
            continue;
        }
        if (audioSession()) {
            failures = 0;
        } else {
            if (++failures == 1) logf("mic: no audio from the phone, retrying");
            WaitForSingleObject(audioWake, backoffMs(failures));
        }
    }
}

// ------------------------------------------------------------------ device names

// The webcam and mic are named after the phone ("<name> Camera", "<name> Mic"). Both names live in
// machine-wide places that need admin rights, so when they differ from the phone's name this app
// starts an elevated copy of itself ("--apply-names <url-encoded name>"), which asks once through UAC.

std::wstring webcamName(const std::wstring& phoneName) { return phoneName + L" Camera"; }
std::wstring micName(const std::wstring& phoneName) { return phoneName + L" Mic"; }

// DirectShow lists the webcam from a subkey of this category key (named after the name it had at
// registration); the entry is the one whose CLSID value is the webcam's.
const wchar_t VIDEO_CATEGORY_KEY[] =
    L"SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11D0-BD3B-00A0C911CE86}\\Instance";
const wchar_t WEBCAM_CLSID[] = L"{5C1E7A2B-3D4F-4A8E-9B61-7E22D04C913A}";

std::wstring webcamInstanceKey() {
    HKEY cat;
    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, VIDEO_CATEGORY_KEY, 0, KEY_READ, &cat) != ERROR_SUCCESS) return L"";
    std::wstring found;
    wchar_t sub[256];
    for (DWORD i = 0;; ++i) {
        DWORD len = 256;
        if (RegEnumKeyExW(cat, i, sub, &len, nullptr, nullptr, nullptr, nullptr) != ERROR_SUCCESS) break;
        wchar_t clsid[64];
        DWORD size = sizeof(clsid);
        if (RegGetValueW(cat, sub, L"CLSID", RRF_RT_REG_SZ, nullptr, clsid, &size) == ERROR_SUCCESS &&
            _wcsicmp(clsid, WEBCAM_CLSID) == 0) {
            found = std::wstring(VIDEO_CATEGORY_KEY) + L"\\" + sub;
            break;
        }
    }
    RegCloseKey(cat);
    return found;
}

std::wstring readWebcamName() {
    std::wstring key = webcamInstanceKey();
    wchar_t buf[256];
    DWORD size = sizeof(buf);
    if (key.empty() || RegGetValueW(HKEY_LOCAL_MACHINE, key.c_str(), L"FriendlyName", RRF_RT_REG_SZ, nullptr, buf, &size) != ERROR_SUCCESS)
        return L"";
    return buf;
}

bool regSetString(HKEY root, const std::wstring& key, const wchar_t* value, const std::wstring& data) {
    return RegSetKeyValueW(root, key.c_str(), value, REG_SZ, data.c_str(), (DWORD)((data.size() + 1) * sizeof(wchar_t))) ==
           ERROR_SUCCESS;
}

bool writeWebcamName(const std::wstring& name) {
    std::wstring key = webcamInstanceKey();
    return !key.empty() && regSetString(HKEY_LOCAL_MACHINE, key, L"FriendlyName", name);
}

// The mic endpoint's own name: the part before " (VB-Audio Virtual Cable)", editable in Sound settings.
std::wstring readMicName() {
    ComPtr<IMMDevice> dev = findMicEndpoint();
    return dev ? deviceString(dev.Get(), PKEY_Device_DeviceDesc) : L"";
}

bool writeMicName(const std::wstring& name) {
    ComPtr<IMMDevice> dev = findMicEndpoint();
    ComPtr<IPropertyStore> props;
    if (!dev || FAILED(dev->OpenPropertyStore(STGM_READWRITE, &props))) return false;
    PROPVARIANT v;
    PropVariantInit(&v);
    v.vt = VT_LPWSTR;
    v.pwszVal = const_cast<wchar_t*>(name.c_str());
    return SUCCEEDED(props->SetValue(PKEY_Device_DeviceDesc, v)) && SUCCEEDED(props->Commit());
}

// Elevated entry point. Returns 0 on success; bit 1 = webcam failed, bit 2 = mic failed.
int applyNamesElevated(const std::wstring& phoneName) {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool cam = writeWebcamName(webcamName(phoneName));
    bool mic = writeMicName(micName(phoneName));
    return (cam ? 0 : 1) | (mic ? 0 : 2);
}

std::mutex namesMutex;
std::wstring namesAttempted;  // asked at most once per name while running

void applyDeviceNames(std::string phoneNameUtf8) {
    std::lock_guard<std::mutex> lock(namesMutex);
    std::wstring phoneName = widen(phoneNameUtf8);
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool current = readWebcamName() == webcamName(phoneName) && readMicName() == micName(phoneName);
    CoUninitialize();
    if (current || namesAttempted == phoneName) return;
    namesAttempted = phoneName;

    std::wstring args = L"--apply-names " + widen(urlEncode(phoneNameUtf8));
    SHELLEXECUTEINFOW sei{sizeof(sei)};
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = L"runas";
    sei.lpFile = exePath.c_str();
    sei.lpParameters = args.c_str();
    sei.nShow = SW_HIDE;
    logf("naming webcam and mic after the phone (admin prompt)");
    if (!ShellExecuteExW(&sei) || !sei.hProcess) {
        logf("device names not changed (admin prompt declined)");
        return;
    }
    DWORD code = waitExit(sei.hProcess);
    logf("device names: webcam %s, mic %s", (code & 1) ? "FAILED" : "ok", (code & 2) ? "FAILED" : "ok");
}

// ------------------------------------------------------------------ tray

bool autostartEnabled() {
    return RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, nullptr, nullptr, nullptr) == ERROR_SUCCESS;
}

void setAutostart(bool on) {
    if (on) regSetString(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, L"\"" + exePath.wstring() + L"\"");
    else RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
}

// Draws a small camera glyph: grey = phone not connected, white = connected, red dot = streaming.
HICON makeIcon(bool connected, bool streaming) {
    const int S = 32;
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
    HBITMAP color = CreateDIBSection(dc, (BITMAPINFO*)&bh, DIB_RGB_COLORS, &bits, nullptr, 0);  // starts transparent
    ReleaseDC(nullptr, dc);
    uint32_t* px = (uint32_t*)bits;
    for (int y = 0; y < S; ++y)
        for (int x = 0; x < S; ++x) {
            bool body = x >= 2 && x <= 21 && y >= 8 && y <= 23 && !((x == 2 || x == 21) && (y == 8 || y == 23));
            bool lens = x >= 22 && x <= 29 && y >= 12 - (x - 22) / 2 && y <= 19 + (x - 22) / 2;
            bool dot = streaming && (x - 11.5) * (x - 11.5) + (y - 15.5) * (y - 15.5) <= 20;
            if (dot) px[y * S + x] = 0xFFE53935;
            else if (body || lens) px[y * S + x] = connected ? 0xFFF2F2F2 : 0xFF8A8A8A;
        }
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
    std::wstring tip = L"SpareEye\nCamera: " + widen(u.camera) + L"\nMic: " + widen(u.mic);
    wcsncpy_s(tray.szTip, tip.c_str(), _TRUNCATE);
    Shell_NotifyIconW(add ? NIM_ADD : NIM_MODIFY, &tray);
}

enum { CMD_AUTOSTART = 1, CMD_LOG, CMD_QUIT };

void showMenu(HWND hwnd) {
    UiState u = uiState();
    HMENU m = CreatePopupMenu();
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, u.connected ? L"Phone: connected" : L"Phone: not connected");
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, (L"Camera: " + widen(u.camera)).c_str());
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, (L"Mic: " + widen(u.mic)).c_str());
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(m, MF_STRING | (autostartEnabled() ? MF_CHECKED : 0), CMD_AUTOSTART, L"Start with Windows");
    AppendMenuW(m, MF_STRING, CMD_LOG, L"Open log");
    AppendMenuW(m, MF_STRING, CMD_QUIT, L"Quit");
    POINT pt;
    GetCursorPos(&pt);
    SetForegroundWindow(hwnd);
    int cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, nullptr);
    DestroyMenu(m);
    if (cmd == CMD_AUTOSTART) setAutostart(!autostartEnabled());
    else if (cmd == CMD_LOG) ShellExecuteW(nullptr, L"open", logPath.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
    else if (cmd == CMD_QUIT) DestroyWindow(hwnd);
}

LRESULT CALLBACK wndProc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_APP_STATUS) {
        updateTray(false);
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

int WINAPI wWinMain(HINSTANCE inst, HINSTANCE, PWSTR, int) {
    wchar_t path[MAX_PATH];
    GetModuleFileNameW(nullptr, path, MAX_PATH);
    exePath = path;
    logPath = exePath.parent_path() / L"spareeye.log";
    statePath = exePath.parent_path() / L"spareeye.state";

    // Command-line uses: "--apply-names <url-encoded name>" (elevated, from this app) and
    // "--autostart on|off" (from install.cmd / uninstall.cmd).
    int argc = 0;
    LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    std::wstring option = argc == 3 ? argv[1] : L"", value = argc == 3 ? argv[2] : L"";
    LocalFree(argv);
    if (option == L"--apply-names") return value.empty() ? 1 : applyNamesElevated(widen(urlDecode(narrow(value))));
    if (option == L"--autostart") {
        setAutostart(value == L"on");
        return 0;
    }

    CreateMutexW(nullptr, TRUE, L"Local\\SpareEyeTray");
    if (GetLastError() == ERROR_ALREADY_EXISTS) return 0;  // already running

    trimLog();
    logf("SpareEye started");
    loadShape(phone);

    adbPath = findTool("adb.exe");
    ffmpegPath = findTool("ffmpeg.exe");
    if (const char* missing = adbPath.empty() ? "adb.exe" : ffmpegPath.empty() ? "ffmpeg.exe" : nullptr) {
        MessageBoxA(nullptr, (std::string(missing) + " not found. Put it next to spareeye.exe or on PATH.").c_str(),
                    "SpareEye", MB_ICONERROR);
        return 1;
    }

    childJob = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION jl{};
    jl.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    SetInformationJobObject(childJob, JobObjectExtendedLimitInformation, &jl, sizeof(jl));
    WSADATA wsa;
    WSAStartup(MAKEWORD(2, 2), &wsa);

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

    std::thread(controlWorker).detach();
    std::thread(videoWorker).detach();
    std::thread(audioWorker).detach();

    MSG msg;
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    logf("SpareEye quit");
    return 0;  // closing the sockets makes the phone stop streaming
}
