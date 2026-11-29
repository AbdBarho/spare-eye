// What each platform supplies to the shared code: processes, the virtual webcam and mic, and
// device names. Windows implements it in windows/*.cpp; see linux/README.md for Linux.
#pragma once

#include <cstddef>
#include <cstdint>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include "net.h"

namespace spareeye {

// An auto-reset signal: set() wakes the next wait() (or the one in progress). Platform code waits
// on native() together with its own events (WaitForMultipleObjects, poll).
class Wake {
public:
    Wake();
    ~Wake();
    Wake(const Wake&) = delete;
    Wake& operator=(const Wake&) = delete;
    void set();
    void wait(int timeoutMs = -1);  // -1: until set
    std::intptr_t native() const { return handle; }  // Windows: an event HANDLE

private:
    std::intptr_t handle;
};

// ------------------------------------------------------------------ processes

// A child process with piped stdin and stdout. It must not outlive this app, even when this app
// is killed (Windows: a job object; Linux: e.g. PR_SET_PDEATHSIG).
class Child {
public:
    virtual ~Child() = default;
    virtual bool write(const char* data, size_t size) = 0;  // to its stdin; false once it is gone
    virtual void closeInput() = 0;
    virtual bool readExact(uint8_t* dst, size_t size) = 0;  // from its stdout; false at its end
    virtual void kill() = 0;
    virtual int wait() = 0;  // its exit code
};

// Starts `args` (args[0] is the program's path) with stdin and stdout piped and stderr discarded.
// `outPipeBytes` is the stdout pipe's size: room for a whole video frame. Null if it cannot start.
std::unique_ptr<Child> startPiped(const std::vector<std::string>& args, size_t outPipeBytes);

// Runs `args` with no window and no pipes and waits for it: its exit code, or -1 if it cannot start.
int runProcess(const std::vector<std::string>& args);

// The path of a tool ("adb", "ffmpeg") in this app's folder or on PATH, or "".
std::string findTool(const std::string& name);

// ------------------------------------------------------------------ virtual webcam

// The webcam that apps on this PC see. The shared code fills it with frames from ffmpeg in
// pixelFormat(), only while an app has it open.
class VirtualCamera {
public:
    virtual ~VirtualCamera() = default;
    virtual const char* pixelFormat() const = 0;  // an ffmpeg pix_fmt, e.g. "bgr24"
    virtual size_t frameBytes() const = 0;
    virtual void send(const uint8_t* frame) = 0;
    virtual void sendBlack() = 0;
    virtual bool inUse() = 0;                 // some app has the webcam open
    virtual void waitForUse(Wake& wake) = 0;  // returns when an app opens it, or when `wake` is set
};

// The webcam with this picture size, replacing any earlier one (which is destroyed first). Null
// with `error` (shown in the tray after "Error: ") when it cannot be made.
std::unique_ptr<VirtualCamera> openVirtualCamera(int width, int height, std::string& error);

// ------------------------------------------------------------------ virtual microphone

// The microphone that apps on this PC see, fed with the phone's PCM (s16le, mono, AUDIO_RATE).
// Created and used on the audio thread only.
class VirtualMic {
public:
    virtual ~VirtualMic() = default;
    // "" when the mic exists, else an error for the tray (shown after "Error: "). Once the mic
    // exists, the platform reports every change in whether any app records from it to
    // micUseChanged (core.h), and sets audioWake when audio devices come or go.
    virtual std::string ready() = 0;
    // Plays the phone's audio from `phone` into the mic, keeping the delay small (about 20 ms),
    // until the phone closes the connection or micWanted() is false (check it whenever `wake` is
    // set). Calls `started` when audio first plays. True if any audio arrived.
    virtual bool play(Socket phone, Wake& wake, const std::function<void()>& started) = 0;
};

std::unique_ptr<VirtualMic> openVirtualMic();

// ------------------------------------------------------------------ device names

// True if the webcam and mic already carry webcamName(phoneName) and micName(phoneName) (core.h).
bool deviceNamesMatch(const std::string& phoneName);

// Gives the webcam and mic those names; may ask for admin rights. Logs the outcome.
void renameDevices(const std::string& phoneName);

}  // namespace spareeye
