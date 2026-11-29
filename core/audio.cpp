// The phone's mic into the virtual mic, only while an app on the PC records from it.

#include "internal.h"

namespace spareeye {

bool micWanted() {
    std::lock_guard<std::mutex> lock(stateMutex);
    return phoneConnected && phone.micOn && micInUse;
}

void micUseChanged(bool inUse, const std::function<std::string()>& recorders) {
    bool was;
    update([&] {
        was = micInUse;
        micInUse = inUse;
    });
    if (inUse && !was) logf("mic opened by %s", recorders().c_str());
    if (!inUse && was) logf("mic closed by all applications");
}

void audioWorker() {
    std::unique_ptr<VirtualMic> mic = openVirtualMic();
    int failures = 0;
    for (;;) {
        std::string error = mic->ready();
        setError(micError, error.empty() ? "" : "Error: " + error);
        if (!error.empty() || !micWanted()) {
            audioWake.wait();
            continue;
        }
        Socket s = connectPhone(AUDIO_PORT);  // first, so the phone starts recording while the mic is set up
        bool received = s != NO_SOCKET && mic->play(s, audioWake, [] {
            logf("mic streaming");
            update([] { micStreaming = true; });
        });
        if (s != NO_SOCKET) closeSocket(s);
        if (received) {
            update([] { micStreaming = false; });
            failures = 0;
        } else {
            if (++failures == 1) logf("mic: no audio from the phone, retrying");
            audioWake.wait(backoffMs(failures));
        }
    }
}

}  // namespace spareeye
