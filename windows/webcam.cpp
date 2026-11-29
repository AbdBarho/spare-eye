// Windows: the webcam is softcam (softcam.dll, a DirectShow source), patched by softcam.patch.

#include "win.h"

#include "softcam.h"

#pragma comment(lib, "softcam.lib")

namespace spareeye {

namespace {

class Softcam : public VirtualCamera {
public:
    scCamera cam;
    std::vector<uint8_t> black;

    Softcam(scCamera c, int w, int h) : cam(c), black((size_t)w * h * 3, 0) {}
    ~Softcam() override { scDeleteCamera(cam); }
    const char* pixelFormat() const override { return "bgr24"; }
    size_t frameBytes() const override { return black.size(); }
    void send(const uint8_t* frame) override { scSendFrame(cam, frame); }
    void sendBlack() override { scSendFrame(cam, black.data()); }
    bool inUse() override { return scIsConnected(cam); }
    void waitForUse(Wake& wake) override {
        HANDLE wakes[] = {(HANDLE)wake.native(), (HANDLE)scGetConnectionEvent(cam)};
        WaitForMultipleObjects(2, wakes, FALSE, INFINITE);
    }
};

}  // namespace

std::unique_ptr<VirtualCamera> openVirtualCamera(int width, int height, std::string& error) {
    scCamera cam = scCreateCamera(width, height, 0);
    if (!cam) {
        error = "webcam not registered (run install.cmd)";
        return nullptr;
    }
    return std::make_unique<Softcam>(cam, width, height);
}

// DirectShow lists the webcam from a subkey of this category key (named after the name it had at
// registration); the entry is the one whose CLSID value is the webcam's.
static const wchar_t VIDEO_CATEGORY_KEY[] =
    L"SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11D0-BD3B-00A0C911CE86}\\Instance";
static const wchar_t WEBCAM_CLSID[] = L"{5C1E7A2B-3D4F-4A8E-9B61-7E22D04C913A}";

static std::wstring webcamInstanceKey() {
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
    return !key.empty() && regSetString(HKEY_LOCAL_MACHINE, key, L"FriendlyName", name);
}

}  // namespace spareeye
