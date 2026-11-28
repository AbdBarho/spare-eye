// PhoneCam for Windows: a tray app that turns the PhoneCam Android app into a webcam
// ("Phone Camera") and a microphone (VB-Cable's "CABLE Output"), over USB via adb.
// All settings live on the phone; this app follows them.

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

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdarg>
#include <cstdio>
#include <deque>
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

constexpr int VIDEO_PORT = 27183;
constexpr int AUDIO_PORT = 27184;
constexpr int CONTROL_PORT = 27185;
constexpr int AUDIO_RATE = 48000;
constexpr int AUDIO_BUFFER_MS = 20;
const wchar_t AUDIO_DEVICE[] = L"CABLE Input";
const wchar_t RUN_KEY[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const wchar_t RUN_VALUE[] = L"PhoneCam";

constexpr UINT WM_APP_STATUS = WM_APP + 1;
constexpr UINT WM_APP_TRAY = WM_APP + 2;

std::string exeDir;
std::string adbPath, ffmpegPath;
HANDLE childJob;
HWND window;

// ------------------------------------------------------------------ shared state

struct PhoneSettings {
    bool camOn = true, micOn = true, mirror = false;
    int cam = 0, width = 1920, height = 1080, rotate = 0;
    std::string name;  // the phone's own name (UTF-8), e.g. "Xperia X Compact"
    bool portrait() const { return rotate % 180 != 0; }
    int outWidth() const { return portrait() ? height : width; }
    int outHeight() const { return portrait() ? width : height; }
};

std::mutex stateMutex;
std::condition_variable stateCv;
bool phoneConnected = false;
bool micInUse = false;     // some app on the PC is recording from the mic
PhoneSettings phone;      // last settings received from the phone
int videoGeneration = 0;   // bumped whenever a video-related setting changes
std::string cameraStatus = "Waiting for the phone";
std::string micStatus = "Waiting for the phone";

void notifyUi() {
    if (window) PostMessageW(window, WM_APP_STATUS, 0, 0);
}

void setCameraStatus(const std::string& s) {
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        if (cameraStatus == s) return;
        cameraStatus = s;
    }
    notifyUi();
}

void setMicStatus(const std::string& s) {
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        if (micStatus == s) return;
        micStatus = s;
    }
    notifyUi();
}

// Waits until something changes (settings, connection) or the timeout passes.
void waitForChange(std::chrono::milliseconds timeout) {
    std::unique_lock<std::mutex> lock(stateMutex);
    stateCv.wait_for(lock, timeout);
}

// ------------------------------------------------------------------ log

std::wstring widen(const std::string& s) {
    int n = MultiByteToWideChar(CP_UTF8, 0, s.c_str(), -1, nullptr, 0);
    std::wstring w(n ? n - 1 : 0, L'\0');
    if (n) MultiByteToWideChar(CP_UTF8, 0, s.c_str(), -1, &w[0], n);
    return w;
}


std::mutex logMutex;
void logf(const char* fmt, ...) {
    std::lock_guard<std::mutex> lock(logMutex);
    FILE* f = std::fopen((exeDir + "\\phonecam.log").c_str(), "a");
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
    std::string path = exeDir + "\\phonecam.log";
    WIN32_FILE_ATTRIBUTE_DATA a;
    if (GetFileAttributesExA(path.c_str(), GetFileExInfoStandard, &a) && a.nFileSizeLow > 1024 * 1024)
        DeleteFileA(path.c_str());
}

// ------------------------------------------------------------------ last-known webcam shape

// Remembered so the webcam has the right shape before the phone is connected.
void saveShape(const PhoneSettings& s) {
    std::ofstream(exeDir + "\\phonecam.state") << s.width << " " << s.height << " " << s.rotate << "\n";
}

void loadShape(PhoneSettings& s) {
    std::ifstream in(exeDir + "\\phonecam.state");
    int w, h, r;
    if (in >> w >> h >> r && w > 0 && h > 0) {
        s.width = w;
        s.height = h;
        s.rotate = r;
    }
}

// ------------------------------------------------------------------ processes

std::string findTool(const char* exe) {
    char buf[MAX_PATH];
    std::string local = exeDir + "\\" + exe;
    if (GetFileAttributesA(local.c_str()) != INVALID_FILE_ATTRIBUTES) return local;
    return SearchPathA(nullptr, exe, nullptr, MAX_PATH, buf, nullptr) ? buf : "";
}

int run(const std::string& cmdline) {
    STARTUPINFOA si{sizeof(si)};
    PROCESS_INFORMATION pi{};
    std::vector<char> cmd(cmdline.begin(), cmdline.end());
    cmd.push_back(0);
    if (!CreateProcessA(nullptr, cmd.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr, nullptr, &si, &pi))
        return -1;
    AssignProcessToJobObject(childJob, pi.hProcess);
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return (int)code;
}

std::string adb(const std::string& args) { return "\"" + adbPath + "\" " + args; }

// Blocks until the phone is attached, then forwards the ports (and optionally starts the app).
void preparePhone(bool startApp) {
    run(adb("wait-for-device"));
    for (int port : {VIDEO_PORT, AUDIO_PORT, CONTROL_PORT})
        run(adb("forward tcp:" + std::to_string(port) + " tcp:" + std::to_string(port)));
    if (startApp) run(adb("shell am startservice -n local.phonecam/.StreamService"));
}

// ------------------------------------------------------------------ sockets

SOCKET connectPhone(int port, const char* firstLine) {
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
    if (firstLine) {
        std::string line = std::string(firstLine) + "\n";
        if (send(s, line.data(), (int)line.size(), 0) != (int)line.size()) {
            closesocket(s);
            return INVALID_SOCKET;
        }
    }
    return s;
}

// ------------------------------------------------------------------ control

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

void applyDeviceNames(const std::string& phoneName);

void applySettingsLine(const std::string& line) {
    std::map<std::string, std::string> kv;
    std::istringstream in(line);
    std::string word;
    in >> word;  // "settings"
    while (in >> word) {
        size_t eq = word.find('=');
        if (eq != std::string::npos) kv[word.substr(0, eq)] = word.substr(eq + 1);
    }
    auto num = [&](const char* k, int def) { try { return kv.count(k) ? std::stoi(kv[k]) : def; } catch (...) { return def; } };
    PhoneSettings s;
    s.camOn = num("camon", 1) != 0;
    s.micOn = num("micon", 1) != 0;
    s.cam = num("cam", 0);
    s.width = num("w", 1920) & ~3;
    s.height = num("h", 1080) & ~3;
    s.rotate = ((num("rotate", 0) % 360) + 360) % 360 / 90 * 90;
    s.mirror = num("mirror", 0) != 0;
    s.name = urlDecode(kv["name"]);
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        const PhoneSettings& p = phone;
        if (!phoneConnected || p.camOn != s.camOn || p.cam != s.cam || p.width != s.width ||
            p.height != s.height || p.rotate != s.rotate || p.mirror != s.mirror)
            ++videoGeneration;
        phone = s;
        phoneConnected = true;
    }
    saveShape(s);
    if (!s.name.empty()) std::thread(applyDeviceNames, s.name).detach();
    logf("phone settings: camera %s, lens %d, %dx%d, rotate %d, mirror %d, mic %s", s.camOn ? "on" : "off", s.cam,
         s.width, s.height, s.rotate, s.mirror, s.micOn ? "on" : "off");
    stateCv.notify_all();
    notifyUi();
}

void controlWorker() {
    int failures = 0;
    for (;;) {
        preparePhone(failures > 0);
        auto t0 = std::chrono::steady_clock::now();
        SOCKET s = connectPhone(CONTROL_PORT, nullptr);
        bool gotSettings = false;
        if (s != INVALID_SOCKET) {
            DWORD timeout = 5000;  // the first settings line arrives immediately when the app runs
            setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char*)&timeout, sizeof(timeout));
            std::string buf;
            char chunk[512];
            int n;
            while ((n = recv(s, chunk, sizeof(chunk), 0)) > 0) {
                if (!gotSettings) {
                    timeout = 0;  // connected: wait indefinitely from now on
                    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (const char*)&timeout, sizeof(timeout));
                }
                buf.append(chunk, n);
                size_t nl;
                while ((nl = buf.find('\n')) != std::string::npos) {
                    std::string line = buf.substr(0, nl);
                    buf.erase(0, nl + 1);
                    if (line.rfind("settings", 0) == 0) {
                        if (!gotSettings) logf("phone connected");
                        gotSettings = true;
                        applySettingsLine(line);
                    }
                }
            }
            closesocket(s);
        }
        bool wasConnected;
        {
            std::lock_guard<std::mutex> lock(stateMutex);
            wasConnected = phoneConnected;
            phoneConnected = false;
            ++videoGeneration;
        }
        if (wasConnected) logf("phone disconnected");
        stateCv.notify_all();
        notifyUi();
        failures = gotSettings ? 0 : failures + 1;
        // A session that ended quickly means the phone or app is not ready: back off a little.
        if (std::chrono::steady_clock::now() - t0 < std::chrono::seconds(3))
            std::this_thread::sleep_for(std::chrono::seconds(std::min(std::max(failures, 1), 5)));
    }
}

// ------------------------------------------------------------------ video

std::string ffmpegCommand(const PhoneSettings& s) {
    std::string vf;
    if (s.rotate == 90) vf += "transpose=1,";
    else if (s.rotate == 180) vf += "hflip,vflip,";
    else if (s.rotate == 270) vf += "transpose=2,";
    if (s.mirror) vf += "hflip,";
    vf += "scale=" + std::to_string(s.outWidth()) + ":" + std::to_string(s.outHeight()) + ",format=bgr24";
    // One decoder thread adds no delay. Above 1080p a single thread cannot keep up with 30 fps
    // (measured ~36 fps max for 4K), so use two, at the cost of one frame of delay.
    std::string threads = (long long)s.width * s.height > 1920LL * 1088 ? "2" : "1";
    return "\"" + ffmpegPath + "\" -hide_banner -loglevel fatal -nostdin"
           " -fflags nobuffer -flags low_delay -probesize 32 -analyzeduration 0 -threads " + threads +
           " -f h264 -i pipe:0 -vf " + vf + " -fps_mode passthrough -f rawvideo pipe:1";
}

bool readExact(HANDLE h, uint8_t* dst, size_t n) {
    while (n) {
        DWORD got = 0;
        if (!ReadFile(h, dst, (DWORD)std::min<size_t>(n, 1 << 20), &got, nullptr) || got == 0) return false;
        dst += got;
        n -= got;
    }
    return true;
}

bool stillWanted(int generation) {
    std::lock_guard<std::mutex> lock(stateMutex);
    return phoneConnected && phone.camOn && videoGeneration == generation;
}

// Streams until the app closes the webcam or the settings change. True if frames arrived.
bool videoSession(scCamera cam, const PhoneSettings& ps, int generation, std::vector<uint8_t>& frame) {
    SOCKET s = connectPhone(VIDEO_PORT, "hello");
    if (s == INVALID_SOCKET) return false;

    SECURITY_ATTRIBUTES sa{sizeof(sa), nullptr, TRUE};
    HANDLE inR, inW, outR, outW;
    CreatePipe(&inR, &inW, &sa, 1 << 20);
    CreatePipe(&outR, &outW, &sa, 1 << 22);
    SetHandleInformation(inW, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(outR, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOA si{sizeof(si)};
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = inR;
    si.hStdOutput = outW;
    si.hStdError = nullptr;  // -loglevel fatal; nothing to show in a tray app
    PROCESS_INFORMATION pi{};
    std::string cmdline = ffmpegCommand(ps);
    std::vector<char> cmd(cmdline.begin(), cmdline.end());
    cmd.push_back(0);
    BOOL started = CreateProcessA(nullptr, cmd.data(), nullptr, nullptr, TRUE, CREATE_NO_WINDOW | CREATE_SUSPENDED,
                                  nullptr, nullptr, &si, &pi);
    CloseHandle(inR);
    CloseHandle(outW);
    if (!started) {
        logf("cannot start ffmpeg (%s)", ffmpegPath.c_str());
        closesocket(s);
        CloseHandle(inW);
        CloseHandle(outR);
        return false;
    }
    AssignProcessToJobObject(childJob, pi.hProcess);
    ResumeThread(pi.hThread);
    CloseHandle(pi.hThread);

    std::thread feeder([s, inW] {
        std::vector<char> buf(1 << 16);
        int n;
        while ((n = recv(s, buf.data(), (int)buf.size(), 0)) > 0) {
            DWORD w;
            if (!WriteFile(inW, buf.data(), n, &w, nullptr)) break;
        }
        CloseHandle(inW);
    });

    bool delivered = false;
    auto t0 = std::chrono::steady_clock::now();
    while (readExact(outR, frame.data(), frame.size())) {
        scSendFrame(cam, frame.data());
        if (!delivered) {
            delivered = true;
            long long ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
            logf("camera streaming %dx%d, first frame after %lld ms", ps.outWidth(), ps.outHeight(), ms);
            setCameraStatus(std::string("In use (") + (ps.cam == 0 ? "back" : "front") + ", " +
                            std::to_string(ps.outWidth()) + "x" + std::to_string(ps.outHeight()) + ")");
        }
        if (!scIsConnected(cam) || !stillWanted(generation)) break;
    }

    shutdown(s, SD_BOTH);
    closesocket(s);
    TerminateProcess(pi.hProcess, 0);
    feeder.join();
    WaitForSingleObject(pi.hProcess, INFINITE);
    CloseHandle(pi.hProcess);
    CloseHandle(outR);
    return delivered;
}

void videoWorker() {
    PhoneSettings shape;
    loadShape(shape);
    scCamera cam = nullptr;
    int camW = 0, camH = 0;
    std::vector<uint8_t> frame;
    auto sendBlack = [&] {
        std::fill(frame.begin(), frame.end(), 0);
        scSendFrame(cam, frame.data());
    };
    for (;;) {
        PhoneSettings ps;
        bool connected;
        int generation;
        {
            std::lock_guard<std::mutex> lock(stateMutex);
            connected = phoneConnected;
            ps = connected ? phone : shape;
            if (connected) shape = phone;
            generation = videoGeneration;
        }
        // The webcam's shape follows the phone's resolution and rotation.
        if (!cam || camW != ps.outWidth() || camH != ps.outHeight()) {
            if (cam) scDeleteCamera(cam);
            camW = ps.outWidth();
            camH = ps.outHeight();
            cam = scCreateCamera(camW, camH, 0);
            if (!cam) {
                logf("ERROR: cannot create the virtual camera (is softcam.dll registered? run install.cmd)");
                setCameraStatus("Error: webcam not registered (run install.cmd)");
                waitForChange(std::chrono::seconds(10));
                continue;
            }
            logf("webcam shape %dx%d", camW, camH);
            frame.assign((size_t)camW * camH * 3, 0);
            sendBlack();
        }
        if (!connected) setCameraStatus("Waiting for the phone");
        else if (!ps.camOn) setCameraStatus("Off (switch it on in the phone app)");
        else setCameraStatus("Ready, not in use");

        if (!scWaitForConnection(cam, 0.5f)) continue;  // no app is using the webcam
        if (!connected || !ps.camOn) {
            sendBlack();
            waitForChange(std::chrono::milliseconds(500));
            continue;
        }
        logf("webcam opened by an application");
        bool ok = videoSession(cam, ps, generation, frame);
        sendBlack();
        if (!ok) {
            logf("camera: no picture from the phone, retrying");
            waitForChange(std::chrono::seconds(1));
        }
    }
}

// ------------------------------------------------------------------ audio

template <class T> struct ComPtr {
    T* p = nullptr;
    ~ComPtr() { if (p) p->Release(); }
    T** operator&() { return &p; }
    T* operator->() { return p; }
};

bool findRenderDevice(const wchar_t* name, IMMDevice** out) {
    ComPtr<IMMDeviceEnumerator> en;
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, __uuidof(IMMDeviceEnumerator), (void**)&en)))
        return false;
    ComPtr<IMMDeviceCollection> list;
    if (FAILED(en->EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE, &list))) return false;
    UINT count = 0;
    list->GetCount(&count);
    for (UINT i = 0; i < count; ++i) {
        IMMDevice* dev = nullptr;
        if (FAILED(list->Item(i, &dev))) continue;
        ComPtr<IPropertyStore> props;
        PROPVARIANT v;
        PropVariantInit(&v);
        bool match = SUCCEEDED(dev->OpenPropertyStore(STGM_READ, &props)) &&
                     SUCCEEDED(props->GetValue(PKEY_Device_FriendlyName, &v)) && v.vt == VT_LPWSTR &&
                     std::wstring(v.pwszVal).find(name) != std::wstring::npos;
        PropVariantClear(&v);
        if (match) {
            *out = dev;
            return true;
        }
        dev->Release();
    }
    return false;
}

bool findMicEndpoint(IMMDevice** out);

// Windows reports each app recording from the mic as an audio session on its endpoint, with a state
// change when the app starts or stops recording. The phone's mic runs only while a session is active.
class MicWatcher : public IAudioSessionNotification, public IAudioSessionEvents {
    std::atomic<ULONG> refs{1};
    std::mutex m;
    std::vector<IAudioSessionControl*> sessions;
    IAudioSessionManager2* manager = nullptr;

    void watch(IAudioSessionControl* c) {
        c->AddRef();
        c->RegisterAudioSessionNotification(this);
        std::lock_guard<std::mutex> lock(m);
        sessions.push_back(c);
    }

    static std::string processName(IAudioSessionControl* c) {
        ComPtr<IAudioSessionControl2> c2;
        DWORD pid = 0;
        if (FAILED(c->QueryInterface(__uuidof(IAudioSessionControl2), (void**)&c2)) || FAILED(c2->GetProcessId(&pid)))
            return "unknown";
        std::string name = "pid " + std::to_string(pid);
        if (HANDLE h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid)) {
            char path[MAX_PATH];
            DWORD len = MAX_PATH;
            if (QueryFullProcessImageNameA(h, 0, path, &len)) name = strrchr(path, '\\') ? strrchr(path, '\\') + 1 : path;
            CloseHandle(h);
        }
        return name;
    }

    void update() {
        std::string users;
        {
            std::lock_guard<std::mutex> lock(m);
            for (IAudioSessionControl* c : sessions) {
                AudioSessionState st;
                if (SUCCEEDED(c->GetState(&st)) && st == AudioSessionStateActive)
                    users += (users.empty() ? "" : ", ") + processName(c);
            }
        }
        bool active = !users.empty();
        {
            std::lock_guard<std::mutex> lock(stateMutex);
            if (micInUse == active) return;
            micInUse = active;
        }
        if (active) logf("mic opened by %s", users.c_str());
        else logf("mic closed by all applications");
        stateCv.notify_all();
    }

public:
    // Starts watching the mic endpoint; false if it does not exist (VB-Cable missing).
    bool start() {
        if (manager) return true;
        ComPtr<IMMDevice> dev;
        if (!findMicEndpoint(&dev.p)) return false;
        IAudioSessionManager2* mgr = nullptr;
        if (FAILED(dev->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL, nullptr, (void**)&mgr))) return false;
        mgr->RegisterSessionNotification(this);
        ComPtr<IAudioSessionEnumerator> list;  // also required before session notifications are delivered
        if (SUCCEEDED(mgr->GetSessionEnumerator(&list))) {
            int count = 0;
            list->GetCount(&count);
            for (int i = 0; i < count; ++i) {
                ComPtr<IAudioSessionControl> c;
                if (SUCCEEDED(list->GetSession(i, &c))) watch(c.p);
            }
        }
        manager = mgr;
        update();
        return true;
    }

    // Drops sessions of apps that have closed. Not allowed inside a session callback, so the audio
    // thread calls it.
    void prune() {
        std::vector<IAudioSessionControl*> gone;
        {
            std::lock_guard<std::mutex> lock(m);
            for (auto it = sessions.begin(); it != sessions.end();) {
                AudioSessionState st;
                if (FAILED((*it)->GetState(&st)) || st == AudioSessionStateExpired) {
                    gone.push_back(*it);
                    it = sessions.erase(it);
                } else {
                    ++it;
                }
            }
        }
        for (IAudioSessionControl* c : gone) {
            c->UnregisterAudioSessionNotification(this);
            c->Release();
        }
    }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IAudioSessionNotification))
            *out = static_cast<IAudioSessionNotification*>(this);
        else if (iid == __uuidof(IAudioSessionEvents))
            *out = static_cast<IAudioSessionEvents*>(this);
        else
            return *out = nullptr, E_NOINTERFACE;
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override { return --refs; }  // lives as long as the app

    HRESULT STDMETHODCALLTYPE OnSessionCreated(IAudioSessionControl* c) override {
        watch(c);
        update();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE OnStateChanged(AudioSessionState) override {
        update();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE OnSessionDisconnected(AudioSessionDisconnectReason) override {
        update();
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE OnDisplayNameChanged(LPCWSTR, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnIconPathChanged(LPCWSTR, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnSimpleVolumeChanged(float, BOOL, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnChannelVolumeChanged(DWORD, float[], DWORD, LPCGUID) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnGroupingParamChanged(LPCGUID, LPCGUID) override { return S_OK; }
};

MicWatcher micWatcher;

bool micWanted() {
    std::lock_guard<std::mutex> lock(stateMutex);
    return phoneConnected && phone.micOn && micInUse;
}

// Streams until no app records from the mic, it is switched off or the phone goes away. True if audio arrived.
bool audioSession() {
    ComPtr<IMMDevice> dev;
    if (!findRenderDevice(AUDIO_DEVICE, &dev.p)) {
        setMicStatus("Error: VB-Cable not installed");
        logf("ERROR: playback device \"CABLE Input\" not found; install VB-Cable");
        return false;
    }
    ComPtr<IAudioClient> client;
    if (FAILED(dev->Activate(__uuidof(IAudioClient), CLSCTX_ALL, nullptr, (void**)&client))) return false;
    WAVEFORMATEX wf{};
    wf.wFormatTag = WAVE_FORMAT_PCM;
    wf.nChannels = 1;
    wf.nSamplesPerSec = AUDIO_RATE;
    wf.wBitsPerSample = 16;
    wf.nBlockAlign = 2;
    wf.nAvgBytesPerSec = AUDIO_RATE * 2;
    REFERENCE_TIME period = 0;
    client->GetDevicePeriod(&period, nullptr);
    HRESULT hr = client->Initialize(AUDCLNT_SHAREMODE_SHARED,
                                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
                                        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                                    period, 0, &wf, nullptr);
    if (FAILED(hr)) {
        logf("ERROR: cannot open CABLE Input (0x%08lx)", (unsigned long)hr);
        return false;
    }
    HANDLE ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    client->SetEventHandle(ev);
    UINT32 bufFrames = 0;
    client->GetBufferSize(&bufFrames);
    ComPtr<IAudioRenderClient> render;
    client->GetService(__uuidof(IAudioRenderClient), (void**)&render);
    const UINT32 periodFrames = (UINT32)(period * AUDIO_RATE / 10000000);

    SOCKET s = connectPhone(AUDIO_PORT, "hello");
    if (s == INVALID_SOCKET) {
        CloseHandle(ev);
        return false;
    }
    std::mutex qm;
    std::deque<int16_t> q;
    std::atomic<bool> alive{true}, received{false};
    std::thread rx([&] {
        std::vector<char> buf(4096);
        int carry = -1, n;
        while ((n = recv(s, buf.data(), (int)buf.size(), 0)) > 0) {
            std::lock_guard<std::mutex> lock(qm);
            int i = 0;
            if (carry >= 0) {
                q.push_back((int16_t)(carry | ((uint8_t)buf[0] << 8)));
                i = 1;
                carry = -1;
            }
            for (; i + 1 < n; i += 2) q.push_back((int16_t)((uint8_t)buf[i] | ((uint8_t)buf[i + 1] << 8)));
            if (i < n) carry = (uint8_t)buf[i];
            received = true;
        }
        alive = false;
        SetEvent(ev);
    });

    const size_t target = (size_t)AUDIO_RATE * AUDIO_BUFFER_MS / 1000;
    bool announced = false;
    client->Start();
    while (alive && micWanted()) {
        WaitForSingleObject(ev, 200);
        UINT32 padding = 0;
        if (FAILED(client->GetCurrentPadding(&padding))) break;
        UINT32 room = bufFrames - padding;
        std::lock_guard<std::mutex> lock(qm);
        if (q.size() > target * 3) q.erase(q.begin(), q.end() - target);  // keep the delay bounded
        UINT32 n = (UINT32)std::min<size_t>(room, q.size());
        BYTE* p;
        if (n == 0) {
            if (padding < periodFrames) {  // underrun: just enough silence to keep the device running
                UINT32 fill = periodFrames - padding;
                if (SUCCEEDED(render->GetBuffer(fill, &p))) render->ReleaseBuffer(fill, AUDCLNT_BUFFERFLAGS_SILENT);
            }
            continue;
        }
        if (FAILED(render->GetBuffer(n, &p))) break;
        std::copy(q.begin(), q.begin() + n, (int16_t*)p);
        q.erase(q.begin(), q.begin() + n);
        render->ReleaseBuffer(n, 0);
        if (!announced) {
            announced = true;
            logf("mic streaming");
            setMicStatus("In use");
        }
    }
    client->Stop();
    shutdown(s, SD_BOTH);
    closesocket(s);
    rx.join();
    CloseHandle(ev);
    return received;
}

void audioWorker() {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    for (;;) {
        micWatcher.prune();
        bool watching = micWatcher.start();
        {
            std::unique_lock<std::mutex> lock(stateMutex);
            for (;;) {
                if (phoneConnected && phone.micOn && micInUse) break;
                std::string status = !phoneConnected ? "Waiting for the phone"
                                     : !watching     ? "Error: VB-Cable not installed"
                                     : !phone.micOn  ? "Off (switch it on in the phone app)"
                                                     : "Ready, not in use";
                if (micStatus != status) {
                    micStatus = status;
                    notifyUi();
                }
                if (!watching && phoneConnected) {
                    stateCv.wait_for(lock, std::chrono::seconds(10));
                    break;  // look for VB-Cable again
                }
                stateCv.wait(lock);
            }
        }
        if (!micWanted()) continue;
        if (!audioSession()) waitForChange(std::chrono::seconds(1));
    }
}

// ------------------------------------------------------------------ device names

// The webcam and mic are named after the phone ("<name> Camera", "<name> Mic"). Both names live in
// machine-wide places that need admin rights, so when they differ from the phone's name this app
// starts an elevated copy of itself ("--apply-names <name>"), which asks once through UAC.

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

bool writeWebcamName(const std::wstring& name) {
    std::wstring key = webcamInstanceKey();
    HKEY k;
    if (key.empty() || RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.c_str(), 0, KEY_SET_VALUE, &k) != ERROR_SUCCESS) return false;
    LSTATUS r = RegSetValueExW(k, L"FriendlyName", 0, REG_SZ, (const BYTE*)name.c_str(), (DWORD)((name.size() + 1) * sizeof(wchar_t)));
    RegCloseKey(k);
    return r == ERROR_SUCCESS;
}

// VB-Cable's recording endpoint ("CABLE Output (VB-Audio Virtual Cable)" by default).
bool findMicEndpoint(IMMDevice** out) {
    ComPtr<IMMDeviceEnumerator> en;
    if (FAILED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, __uuidof(IMMDeviceEnumerator), (void**)&en)))
        return false;
    ComPtr<IMMDeviceCollection> list;
    if (FAILED(en->EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE, &list))) return false;
    UINT count = 0;
    list->GetCount(&count);
    for (UINT i = 0; i < count; ++i) {
        IMMDevice* dev = nullptr;
        if (FAILED(list->Item(i, &dev))) continue;
        ComPtr<IPropertyStore> props;
        PROPVARIANT v;
        PropVariantInit(&v);
        bool match = SUCCEEDED(dev->OpenPropertyStore(STGM_READ, &props)) &&
                     SUCCEEDED(props->GetValue(PKEY_Device_FriendlyName, &v)) && v.vt == VT_LPWSTR &&
                     std::wstring(v.pwszVal).find(L"VB-Audio Virtual Cable") != std::wstring::npos;
        PropVariantClear(&v);
        if (match) {
            *out = dev;
            return true;
        }
        dev->Release();
    }
    return false;
}

// The endpoint's own name: the part before " (VB-Audio Virtual Cable)", editable in Sound settings.
std::wstring readMicName() {
    ComPtr<IMMDevice> dev;
    if (!findMicEndpoint(&dev.p)) return L"";
    ComPtr<IPropertyStore> props;
    if (FAILED(dev->OpenPropertyStore(STGM_READ, &props))) return L"";
    PROPVARIANT v;
    PropVariantInit(&v);
    std::wstring name;
    if (SUCCEEDED(props->GetValue(PKEY_Device_DeviceDesc, &v)) && v.vt == VT_LPWSTR) name = v.pwszVal;
    PropVariantClear(&v);
    return name;
}

bool writeMicName(const std::wstring& name) {
    ComPtr<IMMDevice> dev;
    if (!findMicEndpoint(&dev.p)) return false;
    ComPtr<IPropertyStore> props;
    if (FAILED(dev->OpenPropertyStore(STGM_READWRITE, &props))) return false;
    PROPVARIANT v;
    PropVariantInit(&v);
    v.vt = VT_LPWSTR;
    v.pwszVal = const_cast<wchar_t*>(name.c_str());
    return SUCCEEDED(props->SetValue(PKEY_Device_DeviceDesc, v)) && SUCCEEDED(props->Commit());
}

// Elevated entry point: phonecam.exe --apply-names "<phone name>". Returns 0 on success.
int applyNamesElevated(const std::wstring& phoneName) {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool cam = writeWebcamName(phoneName + L" Camera");
    bool mic = writeMicName(phoneName + L" Mic");
    return (cam ? 0 : 1) | (mic ? 0 : 2);
}

std::mutex namesMutex;
std::wstring namesAttempted;  // asked at most once per name while running

void applyDeviceNames(const std::string& phoneNameUtf8) {
    std::lock_guard<std::mutex> lock(namesMutex);
    std::wstring phoneName = widen(phoneNameUtf8);
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    std::wstring camWant = phoneName + L" Camera", micWant = phoneName + L" Mic";
    if (readWebcamName() == camWant && readMicName() == micWant) return;
    if (namesAttempted == phoneName) return;
    namesAttempted = phoneName;

    wchar_t exe[MAX_PATH];
    GetModuleFileNameW(nullptr, exe, MAX_PATH);
    std::wstring args = L"--apply-names \"" + phoneName + L"\"";
    SHELLEXECUTEINFOW sei{sizeof(sei)};
    sei.fMask = SEE_MASK_NOCLOSEPROCESS;
    sei.lpVerb = L"runas";
    sei.lpFile = exe;
    sei.lpParameters = args.c_str();
    sei.nShow = SW_HIDE;
    logf("naming webcam and mic after the phone (admin prompt)");
    if (!ShellExecuteExW(&sei) || !sei.hProcess) {
        logf("device names not changed (admin prompt declined)");
        return;
    }
    WaitForSingleObject(sei.hProcess, INFINITE);
    DWORD code = 1;
    GetExitCodeProcess(sei.hProcess, &code);
    CloseHandle(sei.hProcess);
    logf("device names: webcam %s, mic %s", (code & 1) ? "FAILED" : "ok", (code & 2) ? "FAILED" : "ok");
}

// ------------------------------------------------------------------ tray

bool autostartEnabled() {
    wchar_t buf[MAX_PATH * 2];
    DWORD size = sizeof(buf);
    return RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, nullptr, buf, &size) == ERROR_SUCCESS;
}

void setAutostart(bool on) {
    HKEY k;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_SET_VALUE, &k) != ERROR_SUCCESS) return;
    if (on) {
        wchar_t path[MAX_PATH];
        GetModuleFileNameW(nullptr, path, MAX_PATH);
        std::wstring cmd = L"\"" + std::wstring(path) + L"\"";
        RegSetValueExW(k, RUN_VALUE, 0, REG_SZ, (const BYTE*)cmd.c_str(), (DWORD)((cmd.size() + 1) * sizeof(wchar_t)));
    } else {
        RegDeleteValueW(k, RUN_VALUE);
    }
    RegCloseKey(k);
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
    HBITMAP color = CreateDIBSection(dc, (BITMAPINFO*)&bh, DIB_RGB_COLORS, &bits, nullptr, 0);
    ReleaseDC(nullptr, dc);
    uint32_t* px = (uint32_t*)bits;
    uint32_t body = connected ? 0xFFF2F2F2 : 0xFF8A8A8A;
    auto put = [&](int x, int y, uint32_t c) { if (x >= 0 && y >= 0 && x < S && y < S) px[y * S + x] = c; };
    for (int y = 0; y < S; ++y)
        for (int x = 0; x < S; ++x) {
            uint32_t c = 0;
            bool inBody = x >= 2 && x <= 21 && y >= 8 && y <= 23 && !((x == 2 || x == 21) && (y == 8 || y == 23));
            bool inLens = (x >= 22 && x <= 29) && (y >= 12 - (x - 22) / 2 && y <= 19 + (x - 22) / 2);
            if (inBody || inLens) c = body;
            put(x, y, c);
        }
    if (streaming)
        for (int y = 0; y < S; ++y)
            for (int x = 0; x < S; ++x)
                if ((x - 11.5) * (x - 11.5) + (y - 15.5) * (y - 15.5) <= 20) put(x, y, 0xFFE53935);
    HBITMAP mask = CreateBitmap(S, S, 1, 1, nullptr);
    ICONINFO ii{TRUE, 0, 0, mask, color};
    HICON icon = CreateIconIndirect(&ii);
    DeleteObject(color);
    DeleteObject(mask);
    return icon;
}

NOTIFYICONDATAW tray{};
HICON trayIcon;
UINT taskbarCreated;

void updateTray(bool add) {
    std::string cam, mic;
    bool connected;
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        cam = cameraStatus;
        mic = micStatus;
        connected = phoneConnected;
    }
    bool streaming = cam.rfind("In use", 0) == 0 || mic == "In use";
    if (trayIcon) DestroyIcon(trayIcon);
    trayIcon = makeIcon(connected, streaming);
    tray.hIcon = trayIcon;
    std::wstring tip = L"PhoneCam\nCamera: " + widen(cam) + L"\nMic: " + widen(mic);
    if (tip.size() > 127) tip.resize(127);
    wcsncpy_s(tray.szTip, tip.c_str(), _TRUNCATE);
    Shell_NotifyIconW(add ? NIM_ADD : NIM_MODIFY, &tray);
}

enum { CMD_AUTOSTART = 1, CMD_LOG, CMD_QUIT };

void showMenu(HWND hwnd) {
    std::string cam, mic;
    bool connected;
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        cam = cameraStatus;
        mic = micStatus;
        connected = phoneConnected;
    }
    HMENU m = CreatePopupMenu();
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, connected ? L"Phone: connected" : L"Phone: not connected");
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, (L"Camera: " + widen(cam)).c_str());
    AppendMenuW(m, MF_STRING | MF_GRAYED, 0, (L"Mic: " + widen(mic)).c_str());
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
    else if (cmd == CMD_LOG) ShellExecuteA(nullptr, "open", (exeDir + "\\phonecam.log").c_str(), nullptr, nullptr, SW_SHOWNORMAL);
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

int WINAPI wWinMain(HINSTANCE inst, HINSTANCE, PWSTR cmdLine, int) {
    if (const wchar_t* a = wcsstr(cmdLine, L"--apply-names")) {
        std::wstring name = a + wcslen(L"--apply-names");
        name.erase(0, name.find_first_not_of(L" \""));
        name.erase(name.find_last_not_of(L" \"") + 1);
        return name.empty() ? 1 : applyNamesElevated(name);
    }

    CreateMutexW(nullptr, TRUE, L"Local\\PhoneCamTray");
    if (GetLastError() == ERROR_ALREADY_EXISTS) return 0;  // already running

    char path[MAX_PATH];
    GetModuleFileNameA(nullptr, path, MAX_PATH);
    exeDir = path;
    exeDir = exeDir.substr(0, exeDir.find_last_of('\\'));
    trimLog();
    logf("PhoneCam started");

    adbPath = findTool("adb.exe");
    ffmpegPath = findTool("ffmpeg.exe");
    if (adbPath.empty() || ffmpegPath.empty()) {
        MessageBoxA(nullptr, adbPath.empty() ? "adb.exe not found. Put it next to phonecam.exe or on PATH."
                                             : "ffmpeg.exe not found. Put it next to phonecam.exe or on PATH.",
                    "PhoneCam", MB_ICONERROR);
        return 1;
    }

    childJob = CreateJobObjectA(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION jl{};
    jl.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    SetInformationJobObject(childJob, JobObjectExtendedLimitInformation, &jl, sizeof(jl));
    WSADATA wsa;
    WSAStartup(MAKEWORD(2, 2), &wsa);

    WNDCLASSW wc{};
    wc.lpfnWndProc = wndProc;
    wc.hInstance = inst;
    wc.lpszClassName = L"PhoneCamTray";
    RegisterClassW(&wc);
    // a hidden top-level window (not message-only) so it receives the TaskbarCreated broadcast
    window = CreateWindowW(wc.lpszClassName, L"PhoneCam", WS_OVERLAPPED, 0, 0, 0, 0, nullptr, nullptr, inst, nullptr);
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
    logf("PhoneCam quit");
    return 0;  // closing the sockets makes the phone stop streaming
}
