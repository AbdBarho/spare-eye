# SpareEye for Linux (Ubuntu): brief

The Linux PC app is not written yet. This brief is for whoever writes it. It should do what the Windows app does: turn the phone into a webcam and a microphone over USB, from a tray icon whose menu holds every phone setting. Read the top-level `README.md` first; it describes the phone app, the protocol and the Windows app.

## What is already done

- The phone app needs no changes: it talks over adb-forwarded TCP ports, which work the same on Linux.
- `core/` is the platform-independent PC code, and the Windows app is built on it. It covers:
  - the phone protocol and settings;
  - the control connection: adb setup, reconnecting, commands to the phone;
  - the video worker: H.264 from the phone through ffmpeg into the webcam, only while an app has the webcam open;
  - the audio worker: the phone's PCM into the mic, only while an app records;
  - the log, the remembered webcam shape, and when to rename the devices;
  - the tray's contents: status and tooltip texts, the icon as 32×32 ARGB pixels (`trayIconPixels`), the whole menu as data (`trayMenu`, `choose`), and the zoom and focus sliders' behaviour (`AdjustModel`).
- `core/net.cpp` already has a POSIX branch, but it has not been compiled yet.

## What to write

All of the following goes in `linux/`.

1. **`platform.h`**, implemented for Linux. Each declaration there says what it must do.
   - `Wake`: an auto-reset signal. An eventfd works, because `native()` can then be polled together with other fds.
   - `startPiped`, `runProcess`, `findTool`: `fork`/`exec`. Children must die with the app (`PR_SET_PDEATHSIG`). Set the stdout pipe's size with `F_SETPIPE_SZ`.
   - `openVirtualCamera`: the webcam (see Webcam below).
   - `openVirtualMic`: the mic (see Microphone below).
   - `deviceNamesMatch`, `renameDevices`: name the webcam and mic `<phone name> Camera` and `<phone name> Mic`.
2. **The tray and `main`**, as in `windows/tray.cpp`:
   - Command line: `--autostart on|off`. `--apply-names` exists only if renaming needs root.
   - Allow only one running instance (a lock file).
   - `startCore(dataDir)`, where `dataDir` is e.g. `$XDG_STATE_HOME/spareeye`. If it returns a missing tool's name, show an error.
   - Set `onStateChanged` to a function that redraws on the UI thread (e.g. `g_idle_add`), then call `startWorkers()`.
   - A tray icon built from `trayIconPixels`, with `trayTooltip` as its tooltip.
   - A menu drawn from `trayMenu("Start at login", …)`. A chosen item goes to `choose(item)`, then the UI does what the returned `UiAction` says.
   - A small "Zoom and focus" window with two 0-100 sliders driven by `AdjustModel`, kept above other windows. Esc closes it.
   - Start at login: `~/.config/autostart/spareeye.desktop`.
3. **`build.sh`**, building `core/*.cpp` and `linux/*.cpp` with g++ (C++17). It should output to a folder like `SpareEye/`.
4. **An install script**, the counterpart of `SpareEye/install.cmd`: it sets up the virtual webcam and mic and turns on start at login.
5. **Docs**: add the Linux app to the top-level `README.md` (use, requirements, how it works, build).

## Ubuntu parts

None of these are verified yet. Check each before relying on it.

### Webcam: v4l2loopback (`v4l2loopback-dkms`)
- Load it with `exclusive_caps=1` so that browsers list it as a camera. `card_label=` gives it its name, which needs root at module load, e.g. a file in `/etc/modprobe.d/`.
- The core asks `VirtualCamera::pixelFormat()` which ffmpeg format to produce. Choose one that v4l2loopback and the common apps accept, e.g. `yuv420p` or `yuyv422`. `sendBlack()` must write black in that format (zero bytes are green in YUV).
- **Open question: detecting when an app opens the webcam.** The phone should stream only while some app uses the webcam (`inUse`, `waitForUse`). Recent v4l2loopback versions may signal reader count changes through a V4L2 event; check whether the version in Ubuntu's package does. If there is no event, a timer that checks for readers is not acceptable. Find another event-based way, or ask the user whether the webcam may stream all the time.

### Microphone: PipeWire (Ubuntu's default), through its PulseAudio interface
- Create a virtual source that apps can record from, named after the phone, and play the phone's PCM (s16le, mono, 48 kHz) into it with about 20 ms of delay. Ways to do this include a null sink plus a remapped monitor source, `module-pipe-source`, or a PipeWire virtual source.
- Which apps record (`micUseChanged`): subscribe to source-output events, e.g. libpulse's subscription API or `pactl subscribe`, and report every change. Name the recording apps for the log.
- When audio devices come or go, call `audioWake.set()`.

### Phone over USB
- adb is the `adb` package. The phone must be authorised for this PC (USB debugging prompt), and the user must be allowed to access the USB device, through udev rules (e.g. `android-sdk-platform-tools-common`).

### Tray
- Ubuntu's GNOME shows tray icons through the AppIndicator extension. AppIndicator icons have no click events and no tooltip, so the menu opens on click, and the status lines at the top of the menu take the tooltip's place.
- libayatana-appindicator (GTK 3) for the icon and menu, and GTK 3 for the sliders' window.

## Behaviour to match

- Settings live on the phone. The PC only shows them and sends `set` and `refocus` commands.
- The webcam's picture size follows the phone's resolution and rotation, with portrait for 90° and 270°. When the phone is not connected, the last shape is used.
- The camera streams only while an app has the webcam open, and the mic only while an app records. Between streams the webcam shows black.
- The app reconnects on its own when the phone is unplugged, rebooted, or the phone app restarts. Waits between retries back off (`backoffMs`).
- React to events, never poll on a timer.
- Log to `spareeye.log` in the data folder ("Open log" opens it).

## Developing on this PC

This Windows PC has Ubuntu 24.04 in WSL 2, without g++ installed yet. WSL can compile and test `core/` and the parts that don't need devices. v4l2loopback, USB access to the phone and the tray need a real Ubuntu machine (or extra WSL setup: usbipd for USB, a custom kernel for v4l2loopback).
