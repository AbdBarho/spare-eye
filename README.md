# SpareEye

Uses a Sony Xperia X Compact as a USB webcam and microphone for this PC. The settings live on the phone and can be changed in the SpareEye app on the phone or in the SpareEye window on the PC, which stays in the tray when closed.

| Windows device | Name |
|---|---|
| Webcam | `<phone name> Camera`, e.g. `Xperia X Compact Camera` |
| Microphone | `<phone name> Mic (VB-Audio Virtual Cable)` |

The phone name is the phone's Bluetooth name (Settings > Bluetooth > Rename this device). When the PC sees a phone name that differs from the current device names, it asks once for admin rights and renames both. Apps need a restart to show a new name.

## Use

1. Keep the phone plugged into the PC by USB. It can stay locked with the screen off.
2. Keep `SpareEye\spareeye.exe` running on the PC. Closing its window leaves it in the tray; click the tray icon (or start `spareeye.exe` again: it finds the running copy on localhost port 27186) to reopen it. To start it with Windows, turn on **Start with Windows** in the window; it then starts in the tray.
3. In any app (Discord, Zoom, OBS, Teams, browsers), choose **Xperia X Compact Camera** as the camera and **Xperia X Compact Mic** as the microphone.

The phone camera and mic run only while an app on the PC uses them; the camera also runs while the PC window is open, for its preview. The picture appears about 1 s after an app opens the webcam; sound about 0.25 s after an app starts recording from the mic.

## Phone app

Tap **SpareEye** on the phone to open it.

- **Preview**: shows the picture as the PC receives it, including rotation and mirror, at up to 1280 pixels wide. It stays at the top while the settings below it scroll. Opening or closing the app changes the camera's outputs, which briefly interrupts a running PC stream.
- **Status**: PC connection, camera, microphone, battery and charge limit.
- **Camera**: on/off, lens (back/front), rotation (0°/90°/180°/270°), mirror, resolution and frame rate. The resolution and frame-rate lists are read from the selected camera and the phone's video encoder (back: up to 3840×2160, front: up to 1920×1080; both 30 fps max). Bitrate scales with resolution and frame rate (8 Mbit/s at 1080p30). Above 1080p the PC decodes with two threads, adding one frame (~33 ms) of delay.
- **Zoom, focus and exposure**: zoom 1.0-8.0× (digital, into the centre of the picture; the slider is logarithmic); focus Auto (continuous), Locked or Manual; Refocus; focus distance (Manual); exposure lock; white balance lock. Locked focus, exposure and white balance are set once the camera settles after it starts (at most 2 s), then held until the camera restarts; Refocus scans for focus once and holds it. Manual starts at the distance the lens is at; the distance shown is approximate (the phone reports its focus calibration as approximate). Focus controls need a camera with autofocus (the back camera; the front camera is fixed-focus).
- **Microphone**: on/off, mode (Standard, Raw = less processing, Camcorder).
- **Battery**: charge limit on/off and where charging stops (60/70/80 %). Charging resumes 10 % below the limit.

Settings take effect immediately and are kept across restarts. A camera setting change restarts a running PC stream (about 1 s); zoom, focus and exposure changes do not. Rotation 90°/270° makes the webcam portrait (1080×1920). When rotation switches between landscape and portrait, or the resolution changes, apps on the PC must reopen the camera.

If another phone app takes the camera, SpareEye shows the error and uses the camera again as soon as it is free.

The phone notification shows the same status, including the battery limit.

## PC window

One screen with every phone app setting:

- **Preview**: the picture as apps receive it (rotation, mirror), up to 1280 pixels wide, with the camera's status under it. The camera streams while the window is open, so the preview works with no app using the webcam.
- Under the preview: zoom, focus (Auto, Locked, Manual, Refocus), focus distance, exposure and white balance lock.
- Beside it: **Camera** (on/off, lens, rotation, mirror, resolution, frame rate), **Microphone** (on/off, status, mode), **Battery** (charge limit, stop at), **Start with Windows** and **Open log**.

Closing the window or pressing Esc leaves SpareEye in the tray. The tray menu has **Open SpareEye** and **Quit**; the tooltip shows the camera and mic status.

| Tray icon | Meaning |
|---|---|
| Grey camera | Phone not connected |
| White camera | Phone connected |
| Red dot | Camera or mic streaming |

The log is `SpareEye\spareeye.log`; it names the apps that open the mic and the settings changed from the PC.

## How it works

```
Phone (SpareEye app)                             PC (spareeye.exe)
 settings ------------------> TCP 27185 ─┐
 camera -> H.264 encoder ---> TCP 27183 ─┼─ USB (adb forward) ─┬─> ffmpeg decode + rotate -> softcam.dll -> webcam
 mic -> PCM 48 kHz mono ----> TCP 27184 ─┘                     └─> WASAPI -> VB-Cable "CABLE Input" -> mic
```

- The phone app listens on `127.0.0.1` ports 27183 (video), 27184 (audio) and 27185 (control). `spareeye.exe` runs `adb forward` for all three, starts the app's service, and reconnects on its own when the phone or app restarts.
- Control: the phone sends a line like `settings camon=1 cam=0 rotate=0 mirror=0 w=1920 h=1080 fps=30 zoom=10 focus=auto focuspos=35 aelock=0 awblock=0 micon=1 micmode=standard chargelimit=1 chargestop=60 camerr= name=Xperia%20X%20Compact modes=1920x1080:10.15.30,1280x720:10.15.30 hasaf=1 hasmf=1 hasaelock=1 hasawblock=1 maxzoom=80 minfocus=8.333333` when the PC connects and whenever it changes. `camerr` is set while the phone cannot run the camera; the PC then waits instead of retrying. `modes` (sizes with their frame rates), the `has...` flags, `maxzoom` and `minfocus` (nearest focus, in diopters) describe the selected camera. `zoom` is in tenths (10 = 1×). `focuspos` runs from 0 (far) to 100 (nearest focus, 12 cm on this phone), squared onto the lens's diopter range so that 0.3-2 m get most of it.
- The PC changes settings by sending `set key=value ...` (any of the settings keys; invalid values are ignored) and focuses a locked focus again with `refocus`.
- Video: the phone sends one line describing the stream (`video cam=0 w=1920 h=1080 fps=30 rotate=0 mirror=0`), then raw H.264 (Annex B, Baseline, keyframe first and every 60 s). It closes the connection when any of those values change, and the PC reconnects. Rotation and mirror are applied on the PC by ffmpeg.
- Audio: the phone sends PCM s16le, mono, 48 kHz in 10 ms chunks. The PC keeps a 20 ms buffer and connects only while an app records from the mic: Windows reports each recording app as an active audio session on VB-Cable's recording endpoint.
- The phone keeps the camera open while the PC stream or the app preview uses it, and only replaces the capture session when the outputs change.
- The webcam is [softcam](https://github.com/tshino/softcam) (MIT), patched by `pc\softcam.patch` (see Build). It registers as `Phone Camera` until the phone's name is applied.
- Renaming: `spareeye.exe --apply-names <url-encoded name>` (run elevated) sets the webcam's `FriendlyName` under `HKLM\SOFTWARE\Classes\CLSID\{860BB310-5D01-11D0-BD3B-00A0C911CE86}\Instance` and the name of VB-Cable's recording endpoint (`CABLE Output` by default).
- `spareeye.exe --autostart on|off` sets the Start with Windows entry (used by `install.cmd` and `uninstall.cmd`).
- `SpareEye\spareeye.state` remembers the webcam's shape for when the phone is not connected.

## Phone

- Sony Xperia X Compact (F5321), Android 6.0.1, rooted with Magisk.
- The app `local.spareeye` starts at boot as a foreground service.
- The charge limit writes `/sys/class/power_supply/battery/battery_charging_enabled` with root, and reads it back each time so the limit holds if something else changes it. USB stays connected while charging is paused. If the app is uninstalled while charging is paused, charging comes back on after a reboot.
- Install or update: `adb install -r -g SpareEye\SpareEye.apk`

The phone cannot act as a native USB webcam or mic: its kernel has no UVC gadget, and Windows rejects its USB audio mode (`audio_source`, Code 10). That is why the PC needs softcam and VB-Cable.

## PC requirements

- Windows 10, 64-bit apps (the webcam DLL is x64 only).
- VB-Cable: installer in `_buildtools\vbcable\VBCABLE_Setup_x64.exe`.
- `SpareEye\install.cmd` turns on Start with Windows, registers `softcam.dll` (asks for admin rights) and starts SpareEye.
- `adb.exe` and `ffmpeg.exe` next to `spareeye.exe` or on `PATH`.

## Remove

1. `SpareEye\uninstall.cmd` (stops SpareEye, removes the autostart entry and the webcam)
2. Settings > Apps > VB-Audio Virtual Cable > Uninstall
3. On the phone: uninstall `SpareEye`

## Build

| Part | Source | Build | Output |
|---|---|---|---|
| Phone app | `android\` | `powershell android\build.ps1` | `android\SpareEye.apk` |
| PC app, Windows | `pc\` | `pc\build.cmd` | `SpareEye\spareeye.exe`, `SpareEye\softcam.dll` |
| PC app, Linux | `pc/` | not written yet (see `pc/linux.md`) | |

Build output, the toolchain and the signing key are not in git (see `.gitignore`).

### PC app source

`pc\` is one Rust crate. `cargo test` in `pc\` runs its tests.

- `src\phone.rs`, `state.rs`, `control.rs`, `video.rs`, `audio.rs`, `ui.rs`, `window.rs`: the part shared by every OS. It has the phone protocol, the shared state, the control, video and audio workers, the log, what the window and tray show (`ui.rs`: status texts, icon pixels, how the zoom and focus sliders follow the phone), and the window and tray icon themselves (`window.rs`, egui via eframe, and tray-icon).
- `src\windows\`: what Windows supplies. `mod.rs` (child processes, wake events, the tray's message wait, renaming, autostart, the UI font), `webcam.rs` (softcam), `mic.rs` (WASAPI, VB-Cable, which apps record).
- `linux.md`: the brief for the Linux version.

### Toolchain

`_buildtools\` holds a portable toolchain, set up once:

| Folder | Contents | Source |
|---|---|---|
| `_buildtools\jdk\<any name>\` | JDK 17 | any JDK 17 build, e.g. Microsoft Build of OpenJDK or Adoptium |
| `_buildtools\sdk\android-14\` | Android build-tools 34 | `https://dl.google.com/android/repository/build-tools_r34-windows.zip` |
| `_buildtools\sdk\android-6.0\` | Android 6.0 platform (`android.jar`) | `https://dl.google.com/android/repository/platform-23_r03.zip` |
| `_buildtools\src\softcam\` | softcam source | `git clone https://github.com/tshino/softcam`, commit `fa38d89`, then `git apply ..\..\..\pc\softcam.patch` |
| `_buildtools\vbcable\` | VB-Cable installer | https://vb-audio.com/Cable/ |

Rust (stable, `x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (C++ workload) are also needed: Rust links with them, and they build softcam.

The phone app uses Java 8 lambdas: `build.ps1` compiles against `android.jar` plus build-tools' `core-lambda-stubs.jar`, and `d8` desugars them for Android 6.0. APIs newer than Android 6.0 (`java.util.function`, streams) are not available.

### softcam.dll

`pc\softcam.patch` changes softcam so that:

- the webcam has its own CLSID and the name `Phone Camera`, and its shared memory and mutex use `SpareEye Softcam/...` names, so it does not clash with other softcam-based apps;
- `scGetConnectionEvent` returns an event that is signaled when an app opens the webcam, so `spareeye.exe` sleeps instead of polling every millisecond;
- its watchdog threads use plain sleeps instead of 1 ms multimedia timers, which held the whole system at 1 ms timer resolution.

Build it with `MSBuild _buildtools\src\softcam\src\softcam\softcam.vcxproj /p:Configuration=Release /p:Platform=x64 /p:SolutionDir=<full path of _buildtools\src\softcam>\`. It outputs to `_buildtools\src\softcam\dist\`; `pc\build.cmd` links against it and copies `dist\bin\x64\softcam.dll`.

### Signing

`build.ps1` signs with `android\signing.keystore` and creates a new one when it is missing. An APK signed with a different key cannot update the installed app: uninstall SpareEye on the phone first (`adb uninstall local.spareeye`), which resets its settings.
