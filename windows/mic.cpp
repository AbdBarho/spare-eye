// Windows: the mic is VB-Cable. SpareEye plays the phone's audio into its playback end ("CABLE
// Input") through WASAPI; apps record from its recording end, which is named after the phone.

#include "win.h"

#include <mmdeviceapi.h>
#include <audioclient.h>
#include <audiopolicy.h>
#include <functiondiscoverykeys_devpkey.h>
#include <wrl/client.h>

#include <algorithm>

namespace spareeye {

using Microsoft::WRL::ComPtr;

namespace {

constexpr int AUDIO_BUFFER_MS = 20;
const wchar_t CABLE_INPUT[] = L"CABLE Input";              // VB-Cable's playback endpoint
const wchar_t CABLE_ADAPTER[] = L"VB-Audio Virtual Cable"; // its adapter; kept when endpoints are renamed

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
    HRESULT STDMETHODCALLTYPE OnDeviceStateChanged(LPCWSTR, DWORD) override { return audioWake.set(), S_OK; }
    HRESULT STDMETHODCALLTYPE OnDeviceAdded(LPCWSTR) override { return audioWake.set(), S_OK; }
    HRESULT STDMETHODCALLTYPE OnDeviceRemoved(LPCWSTR) override { return audioWake.set(), S_OK; }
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
            if (QueryFullProcessImageNameW(h, 0, path, &len)) name = narrow(std::filesystem::path(path).filename().wstring());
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

    void changed() { micUseChanged(anyActive(), [this] { return recorders(); }); }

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

class CableMic : public VirtualMic {
public:
    CableMic() {
        CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        ComPtr<IMMDeviceEnumerator> en;
        if (SUCCEEDED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL, IID_PPV_ARGS(&en))))
            en->RegisterEndpointNotificationCallback(&deviceWatcher);
    }

    std::string ready() override {
        micWatcher.prune();
        return micWatcher.start() ? "" : "VB-Cable not installed";
    }

    // One thread: it wakes for phone data, for the device and for state changes.
    bool play(Socket phone, Wake& wake, const std::function<void()>& started) override {
        SOCKET s = (SOCKET)phone;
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
            HANDLE wakes[] = {socketEv, deviceEv, (HANDLE)wake.native()};
            WaitForMultipleObjects(3, wakes, FALSE, INFINITE);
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
                    started();
                }
            } else if (padding < periodFrames) {  // underrun: just enough silence to keep the device running
                UINT32 fill = periodFrames - padding;
                if (SUCCEEDED(render->GetBuffer(fill, &p))) render->ReleaseBuffer(fill, AUDCLNT_BUFFERFLAGS_SILENT);
            }
        }
        client->Stop();
        WSACloseEvent(socketEv);
        CloseHandle(deviceEv);
        return received;
    }
};

}  // namespace

std::unique_ptr<VirtualMic> openVirtualMic() { return std::make_unique<CableMic>(); }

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

}  // namespace spareeye
