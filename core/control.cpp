// The phone's control connection: adb setup, settings from the phone, commands to it, device names.

#include <chrono>
#include <thread>

#include "internal.h"

namespace spareeye {

// Blocks until the phone is attached, forwards the ports and starts the app's service (a no-op if it runs).
static void preparePhone() {
    runProcess({adbPath, "wait-for-device"});
    for (int port : {VIDEO_PORT, AUDIO_PORT, CONTROL_PORT}) {
        std::string p = "tcp:" + std::to_string(port);
        runProcess({adbPath, "forward", p, p});
    }
    runProcess({adbPath, "shell", "am", "startservice", "-n", "local.spareeye/.StreamService"});
}

// The phone's control connection, for sending it commands.
static std::mutex controlMutex;
static Socket controlSocket = NO_SOCKET;

void sendToPhone(const std::string& command) {
    std::lock_guard<std::mutex> lock(controlMutex);
    if (controlSocket == NO_SOCKET) return;
    std::string line = command + "\n";
    sendAll(controlSocket, line.data(), line.size());
    if (command.rfind("set focuspos=", 0) != 0 && command.rfind("set zoom=", 0) != 0)  // not every slider step
        logf("sent to phone: %s", command.c_str());
}

static std::mutex namesMutex;
static std::string namesAttempted;  // asked at most once per name while running

// Names the webcam and mic after the phone, when they are not already.
static void nameDevices(std::string phoneName) {
    std::lock_guard<std::mutex> lock(namesMutex);
    if (namesAttempted == phoneName || deviceNamesMatch(phoneName)) return;
    namesAttempted = phoneName;
    renameDevices(phoneName);
}

static void applySettingsLine(const std::string& line) {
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
    if (!s.name.empty() && (!wasConnected || prev.name != s.name)) std::thread(nameDevices, s.name).detach();
}

void controlWorker() {
    int failures = 0;
    for (;;) {
        preparePhone();
        Socket s = connectPhone(CONTROL_PORT);
        bool gotSettings = false;
        if (s != NO_SOCKET) {
            {
                std::lock_guard<std::mutex> lock(controlMutex);
                controlSocket = s;
            }
            std::string buf, line;
            while (recvLine(s, buf, line)) {
                if (line.rfind("settings ", 0) != 0) continue;
                if (!gotSettings) logf("phone connected");
                gotSettings = true;
                applySettingsLine(line);
            }
            std::lock_guard<std::mutex> lock(controlMutex);
            controlSocket = NO_SOCKET;
            closeSocket(s);
        }
        bool wasConnected;
        update([&] {
            wasConnected = phoneConnected;
            phoneConnected = false;
        });
        if (wasConnected) logf("phone disconnected");
        failures = gotSettings ? 0 : failures + 1;
        if (failures)  // the phone is attached but the app does not answer yet
            std::this_thread::sleep_for(std::chrono::milliseconds(backoffMs(failures)));
    }
}

}  // namespace spareeye
