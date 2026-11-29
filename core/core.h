// SpareEye's PC side, shared by every platform: the phone protocol, the shared state, the workers
// that stream the phone's camera and mic, and what the tray shows. Strings are UTF-8.
// A platform supplies platform.h and the tray (menu, icon and the zoom and focus window).
#pragma once

#include <cstdint>
#include <filesystem>
#include <functional>
#include <mutex>
#include <optional>
#include <string>
#include <utility>
#include <vector>

#include "platform.h"

namespace spareeye {

constexpr int VIDEO_PORT = 27183;
constexpr int AUDIO_PORT = 27184;
constexpr int CONTROL_PORT = 27185;
constexpr int AUDIO_RATE = 48000;  // the phone's mic: PCM s16le, mono

// ------------------------------------------------------------------ the phone's settings

struct Mode {  // a video size the phone's camera can stream, with its frame rates
    int width, height;
    std::vector<int> fps;
};

struct PhoneSettings {
    bool camOn = true, micOn = true, mirror = false;
    int cam = 0, width = 1920, height = 1080, rotate = 0, fps = 30;
    int zoom = 10;               // tenths: 10 = 1x
    std::string focus = "auto";  // auto | lock | manual
    int focusPos = 35;           // manual focus: 0 far to 100 nearest
    bool aeLock = false, awbLock = false;
    std::string micMode = "standard";
    bool chargeLimit = true;
    int chargeStop = 60;
    std::string camError;  // why the phone cannot run the camera, if it cannot
    std::string name;      // the phone's own name, e.g. "Xperia X Compact"
    // what the selected camera can do
    std::vector<Mode> modes;
    bool hasAf = false, hasMf = false, hasAeLock = false, hasAwbLock = false;
    int maxZoom = 10;            // tenths
    float minFocus = 0;          // nearest focus distance, in diopters
    bool portrait() const { return rotate % 180 != 0; }
    int outWidth() const { return portrait() ? height : width; }
    int outHeight() const { return portrait() ? width : height; }
};

// Reads the phone's "key=value" words (from a "settings ..." or "video ..." line).
PhoneSettings parseSettings(const std::string& line);

// ------------------------------------------------------------------ shared state

// Guarded by stateMutex. Workers publish facts here; the tray describes them.
extern std::mutex stateMutex;
extern bool phoneConnected;
extern PhoneSettings phone;   // last settings received from the phone (last known shape when disconnected)
extern bool micInUse;         // some app on the PC is recording from the mic
extern bool camStreaming, micStreaming;
extern std::string webcamError, micError;  // problems on the PC side

// Set on every change of the shared state; each worker waits on its own.
extern Wake videoWake, audioWake;

// Called after every change of the shared state, on any thread. The tray sets it before
// startWorkers() and uses it to redraw on its own thread.
extern std::function<void()> onStateChanged;

void publish();

template <class F> void update(F change) {
    {
        std::lock_guard<std::mutex> lock(stateMutex);
        change();
    }
    publish();
}

// Sets a PC-side error text, publishing only a real change (workers wake on every publish).
void setError(std::string& field, const std::string& text);

std::pair<PhoneSettings, bool> phoneState();  // the phone's settings, and whether it is connected

// What the tray shows.
struct UiState {
    bool connected, streaming;
    std::string camera, mic;  // status texts
};
UiState uiState();

// ------------------------------------------------------------------ app

extern std::filesystem::path logPath;  // the tray's "Open log"

void logf(const char* fmt, ...);

// Starts logging in `dataDir` (spareeye.log, spareeye.state) and finds adb and ffmpeg. Returns the
// name of a missing tool ("adb", "ffmpeg"), or "".
std::string startCore(const std::filesystem::path& dataDir);

// Starts the threads that keep the phone connected and stream its camera and mic.
void startWorkers();

// Sends the phone "set key=value ..." (change settings) or "refocus". Dropped when not connected.
void sendToPhone(const std::string& command);

// The mic is wanted while the phone is connected, its mic is on and an app records from the PC's mic.
bool micWanted();

// From the platform's mic watcher: whether any app records from the mic now. `recorders` names
// them, for the log.
void micUseChanged(bool inUse, const std::function<std::string()>& recorders);

// The webcam and mic are named after the phone.
std::string webcamName(const std::string& phoneName);  // "<phone> Camera"
std::string micName(const std::string& phoneName);     // "<phone> Mic"

std::string urlEncode(const std::string& v);
std::string urlDecode(const std::string& v);

// ------------------------------------------------------------------ tray

std::string trayTooltip(const UiState& u);  // "SpareEye\nCamera: ...\nMic: ..."

// The tray icon, a camera glyph: grey = phone not connected, white = connected, red dot = streaming.
// TRAY_ICON_SIZE² pixels, row by row from the top, 0xAARRGGBB (0 = transparent).
constexpr int TRAY_ICON_SIZE = 32;
std::vector<uint32_t> trayIconPixels(bool connected, bool streaming);

// What the tray does with a chosen menu item, besides sending its phone command.
enum class UiAction { None, ShowAdjust, ShowAdjustFocus, ToggleAutostart, OpenLog, Quit };

struct MenuItem {
    enum class Kind { Info, Separator, Submenu, Item } kind = Kind::Item;
    std::string label;
    bool enabled = true, checked = false;
    bool radio = false;                // checked shows as a dot: one of a set of choices
    std::string command;               // sent to the phone when chosen
    UiAction action = UiAction::None;
    std::vector<MenuItem> items;       // Submenu
};

// The tray menu (a Submenu whose items are the top level): status, every phone setting laid out
// like the phone app, then "Start with ..." (`autostartLabel`), "Open log" and "Quit".
MenuItem trayMenu(const std::string& autostartLabel, bool autostartOn);

// Sends a chosen item's phone command; returns what the tray must do.
UiAction choose(const MenuItem& item);

// Slider positions and labels, as in the phone app (StreamService.zoomFor, distanceText).
// Zoom is logarithmic over 0-100; focus positions are squared onto the lens's diopter range.
int zoomFor(int maxZoom, int pos);
int zoomPos(int maxZoom, int zoom);
std::string zoomText(int zoom);                    // "2.8×"
std::string distanceText(float minFocus, int pos);  // "∞", "1.2 m", "35 cm"
std::string sizeLabel(int w, int h);               // "1920 × 1080  (1080p, 16:9)"

// The "Zoom and focus" window's two 0-100 sliders. It follows the phone, which may change them too;
// once the user moves a slider, the phone's echoes of those changes must not move it back, so phone
// updates are left out until the window is no longer active.
struct SliderView {
    bool enabled;
    bool update;  // set the slider to `pos` and its value label to `text`; false: leave both
    int pos;
    std::string text;
};

class AdjustModel {
public:
    void reset();                   // the window opened or closed
    void activated(bool active);    // when it becomes inactive, sync both sliders again
    SliderView zoom(int currentPos);  // several positions share a zoom: keeps `currentPos` if it means the phone's zoom
    SliderView focus();
    // The user moved a slider to `pos`: sends it to the phone and returns the value label's text;
    // nothing if `pos` was already sent.
    std::optional<std::string> moved(bool zoom, int pos);

private:
    SliderView view(int& sent, bool enabled, int pos, std::string text);
    int sentZoom = -1, sentFocus = -1;  // the last positions sent, or the phone's
    bool active = false, userMoved = false;
};

}  // namespace spareeye
