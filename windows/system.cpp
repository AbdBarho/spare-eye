// Windows: wake events, child processes, tools and device naming.

#include "win.h"

#include <objbase.h>
#include <shellapi.h>

#pragma comment(lib, "advapi32.lib")
#pragma comment(lib, "ole32.lib")
#pragma comment(lib, "shell32.lib")

namespace spareeye {

std::filesystem::path exePath;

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

bool regSetString(HKEY root, const std::wstring& key, const wchar_t* value, const std::wstring& data) {
    return RegSetKeyValueW(root, key.c_str(), value, REG_SZ, data.c_str(), (DWORD)((data.size() + 1) * sizeof(wchar_t))) ==
           ERROR_SUCCESS;
}

// ------------------------------------------------------------------ wake

Wake::Wake() : handle((std::intptr_t)CreateEventW(nullptr, FALSE, FALSE, nullptr)) {}
Wake::~Wake() { CloseHandle((HANDLE)handle); }
void Wake::set() { SetEvent((HANDLE)handle); }
void Wake::wait(int timeoutMs) { WaitForSingleObject((HANDLE)handle, timeoutMs < 0 ? INFINITE : (DWORD)timeoutMs); }

// ------------------------------------------------------------------ processes

// Children are in a job that kills them when this app ends, however it ends.
static HANDLE childJob() {
    static HANDLE job = [] {
        HANDLE j = CreateJobObjectW(nullptr, nullptr);
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION jl{};
        jl.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(j, JobObjectExtendedLimitInformation, &jl, sizeof(jl));
        return j;
    }();
    return job;
}

static std::string commandLine(const std::vector<std::string>& args) {
    std::string cmd;
    for (const std::string& a : args) {
        if (!cmd.empty()) cmd += ' ';
        cmd += a.empty() || a.find_first_of(" \t") != std::string::npos ? "\"" + a + "\"" : a;
    }
    return cmd;
}

// Starts a child process in the job. With `si`, it inherits its std handles.
static HANDLE spawn(const std::vector<std::string>& args, STARTUPINFOA* si = nullptr) {
    std::string cmd = commandLine(args);
    STARTUPINFOA plain{sizeof(plain)};
    PROCESS_INFORMATION pi{};
    if (!CreateProcessA(nullptr, cmd.data(), nullptr, nullptr, si != nullptr, CREATE_NO_WINDOW | CREATE_SUSPENDED,
                        nullptr, nullptr, si ? si : &plain, &pi))
        return nullptr;
    AssignProcessToJobObject(childJob(), pi.hProcess);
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

int runProcess(const std::vector<std::string>& args) {
    HANDLE p = spawn(args);
    return p ? (int)waitExit(p) : -1;
}

namespace {

class PipedChild : public Child {
public:
    HANDLE process = nullptr, in = nullptr, out = nullptr;

    ~PipedChild() override {
        if (process) CloseHandle(process);
        if (in) CloseHandle(in);
        if (out) CloseHandle(out);
    }
    bool write(const char* data, size_t size) override {
        DWORD w;
        return in && WriteFile(in, data, (DWORD)size, &w, nullptr) && w == size;
    }
    void closeInput() override {
        if (in) CloseHandle(in);
        in = nullptr;
    }
    bool readExact(uint8_t* dst, size_t n) override {
        while (n) {
            DWORD got = 0;
            if (!ReadFile(out, dst, (DWORD)n, &got, nullptr) || got == 0) return false;
            dst += got;
            n -= got;
        }
        return true;
    }
    void kill() override { TerminateProcess(process, 0); }
    int wait() override {
        DWORD code = waitExit(process);
        process = nullptr;
        return (int)code;
    }
};

}  // namespace

std::unique_ptr<Child> startPiped(const std::vector<std::string>& args, size_t outPipeBytes) {
    SECURITY_ATTRIBUTES sa{sizeof(sa), nullptr, TRUE};
    HANDLE inR, inW, outR, outW;
    if (!CreatePipe(&inR, &inW, &sa, 1 << 20)) return nullptr;
    if (!CreatePipe(&outR, &outW, &sa, (DWORD)outPipeBytes)) {
        CloseHandle(inR);
        CloseHandle(inW);
        return nullptr;
    }
    SetHandleInformation(inW, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(outR, HANDLE_FLAG_INHERIT, 0);
    STARTUPINFOA si{sizeof(si)};
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = inR;
    si.hStdOutput = outW;
    si.hStdError = nullptr;
    HANDLE process = spawn(args, &si);
    CloseHandle(inR);
    CloseHandle(outW);
    if (!process) {
        CloseHandle(inW);
        CloseHandle(outR);
        return nullptr;
    }
    auto child = std::make_unique<PipedChild>();
    child->process = process;
    child->in = inW;
    child->out = outR;
    return child;
}

std::string findTool(const std::string& name) {  // the app's own folder first, then PATH
    char buf[MAX_PATH];
    return SearchPathA(nullptr, (name + ".exe").c_str(), nullptr, MAX_PATH, buf, nullptr) ? buf : "";
}

// ------------------------------------------------------------------ device names

// Both names live in machine-wide places that need admin rights, so when they differ from the
// phone's name this app starts an elevated copy of itself ("--apply-names <url-encoded name>"),
// which asks once through UAC.

bool deviceNamesMatch(const std::string& phoneName) {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool match = readWebcamName() == widen(webcamName(phoneName)) && readMicName() == widen(micName(phoneName));
    CoUninitialize();
    return match;
}

void renameDevices(const std::string& phoneName) {
    std::wstring args = L"--apply-names " + widen(urlEncode(phoneName));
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

int applyNamesElevated(const std::string& phoneName) {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool cam = writeWebcamName(widen(webcamName(phoneName)));
    bool mic = writeMicName(widen(micName(phoneName)));
    return (cam ? 0 : 1) | (mic ? 0 : 2);
}

}  // namespace spareeye
