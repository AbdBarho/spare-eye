// The phone's camera into the virtual webcam: H.264 from the phone, decoded, rotated and scaled by ffmpeg.

#include <chrono>
#include <thread>

#include "internal.h"

namespace spareeye {

static std::vector<std::string> ffmpegArgs(const PhoneSettings& s, const char* pixelFormat) {
    // rotation and mirror as one transform: transpose with flip, or a flip alone
    static const char* const transforms[4][2] = {
        {"", "hflip,"},
        {"transpose=clock,", "transpose=cclock_flip,"},
        {"hflip,vflip,", "vflip,"},
        {"transpose=cclock,", "transpose=clock_flip,"},
    };
    std::string vf = std::string(transforms[s.rotate / 90][s.mirror]) + "scale=" + std::to_string(s.outWidth()) +
                     ":" + std::to_string(s.outHeight()) + ",format=" + pixelFormat;
    // One decoder thread adds no delay. Above 1080p a single thread cannot keep up with 30 fps
    // (measured ~36 fps max for 4K), so use two, at the cost of one frame of delay.
    std::string threads = (long long)s.width * s.height > 1920LL * 1088 ? "2" : "1";
    // No "-fflags nobuffer": it drops the packets read while probing, which hold the stream's only
    // keyframe, so nothing would decode until the next one.
    return {ffmpegPath, "-hide_banner", "-loglevel", "fatal", "-nostdin", "-flags", "low_delay", "-probesize", "32",
            "-analyzeduration", "0", "-threads", threads, "-f", "h264", "-i", "pipe:0", "-vf", vf,
            "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1"};
}

enum class Session { Ended, Failed, Reshape };

// Streams the phone's video into the webcam until the app closes the webcam or the phone ends
// the stream (it does when the stream's settings change).
static Session videoSession(VirtualCamera& cam, std::vector<uint8_t>& frame, int camW, int camH) {
    Socket s = connectPhone(VIDEO_PORT);
    if (s == NO_SOCKET) return Session::Failed;
    std::string data, line;
    if (!recvLine(s, data, line) || line.rfind("video ", 0) != 0) {
        closeSocket(s);
        return Session::Failed;
    }
    PhoneSettings v = parseSettings(line);  // what this stream is
    if (v.outWidth() != camW || v.outHeight() != camH) {  // settings changed just now: take the stream's shape
        closeSocket(s);
        update([&] {
            phone.width = v.width;
            phone.height = v.height;
            phone.rotate = v.rotate;
        });
        return Session::Reshape;
    }

    std::unique_ptr<Child> ffmpeg = startPiped(ffmpegArgs(v, cam.pixelFormat()), frame.size());
    if (!ffmpeg) {
        logf("cannot start ffmpeg (%s)", ffmpegPath.c_str());
        closeSocket(s);
        return Session::Failed;
    }

    std::thread feeder([s, child = ffmpeg.get(), first = std::move(data)] {
        bool ok = first.empty() || child->write(first.data(), first.size());
        std::vector<char> buf(1 << 16);
        int n;
        while (ok && (n = recvSome(s, buf.data(), (int)buf.size())) > 0) ok = child->write(buf.data(), n);
        child->closeInput();
    });

    bool delivered = false;
    auto t0 = std::chrono::steady_clock::now();
    while (ffmpeg->readExact(frame.data(), frame.size())) {
        cam.send(frame.data());
        if (!delivered) {
            delivered = true;
            long long ms = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
            logf("camera streaming %dx%d, first frame after %lld ms", camW, camH, ms);
            update([] { camStreaming = true; });
        }
        if (!cam.inUse()) break;
    }

    shutdownSocket(s);  // ends the feeder's recv
    ffmpeg->kill();     // and its write
    feeder.join();
    closeSocket(s);
    ffmpeg->wait();
    if (delivered) update([] { camStreaming = false; });
    return delivered ? Session::Ended : Session::Failed;
}

void videoWorker() {
    std::unique_ptr<VirtualCamera> cam;
    int camW = 0, camH = 0, failures = 0;
    std::vector<uint8_t> frame;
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
            cam.reset();
            camW = ps.outWidth();
            camH = ps.outHeight();
            std::string error;
            cam = openVirtualCamera(camW, camH, error);
            if (!cam) {
                logf("ERROR: cannot create the webcam: %s", error.c_str());
                setError(webcamError, "Error: " + error);
                videoWake.wait(10000);
                continue;
            }
            setError(webcamError, "");
            logf("webcam shape %dx%d", camW, camH);
            frame.assign(cam->frameBytes(), 0);
            cam->sendBlack();
        }
        if (!want || !cam->inUse()) {  // sleep until an app opens the webcam or the state changes
            cam->waitForUse(videoWake);
            failures = 0;
            continue;
        }
        logf("webcam opened by an application");
        Session r = videoSession(*cam, frame, camW, camH);
        cam->sendBlack();
        if (r == Session::Failed) {
            if (++failures == 1) logf("camera: no picture from the phone, retrying");
            videoWake.wait(backoffMs(failures));
        } else {
            failures = 0;
        }
    }
}

}  // namespace spareeye
