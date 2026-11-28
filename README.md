# PhoneCam

Uses a Sony Xperia X Compact as a USB webcam and microphone for this PC. Everything is set from the PhoneCam app on the phone; the PC side runs hidden in the tray.

| Windows device | Name |
|---|---|
| Webcam | `<phone name> Camera`, e.g. `Xperia X Compact Camera` |
| Microphone | `<phone name> Mic (VB-Audio Virtual Cable)` |

The phone name is the phone's Bluetooth name (Settings > Bluetooth > Rename this device). When the PC sees a phone name that differs from the current device names, it asks once for admin rights and renames both. Apps need a restart to show a new name.

## Use

1. Keep the phone plugged into the PC by USB. It can stay locked with the screen off.
2. Keep `PhoneCam\phonecam.exe` running on the PC. It has no window, only a tray icon. To start it with Windows, tick **Start with Windows** in the tray menu.
3. In any app (Discord, Zoom, OBS, Teams, browsers), choose **Xperia X Compact Camera** as the camera and **Xperia X Compact Mic** as the microphone.

The phone camera and mic run only while an app on the PC uses them. The picture appears about 3 s after an app opens the webcam; sound about 0.25 s after an app starts recording from the mic.

## Phone app

Tap **PhoneCam** on the phone to open it.

- **Preview**: shows the picture exactly as the PC receives it, including rotation and mirror. Opening the app restarts the camera, so a PC stream pauses for about a second.
- **Status**: PC connection, camera, microphone, battery and charge limit.
- **Camera**: on/off, lens (back/front), rotation (0°/90°/180°/270°), mirror, resolution and frame rate. The resolution and frame-rate lists are read from the selected camera and the phone's video encoder (back: up to 3840×2160, front: up to 1920×1080; both 30 fps max). Bitrate scales with resolution and frame rate (8 Mbit/s at 1080p30). Above 1080p the PC decodes with two threads, adding one frame (~33 ms) of delay.
- **Microphone**: on/off, mode (Standard, Raw = less processing, Camcorder).
- **Battery**: charge limit on/off and where charging stops (60/70/80 %). Charging resumes 10 % below the limit.

Settings take effect immediately and are kept across restarts. Rotation 90°/270° makes the webcam portrait (1080×1920). When rotation switches between landscape and portrait, or the resolution changes, apps on the PC must reopen the camera.

The phone notification shows the same status, including the battery limit.

## Tray icon

| Icon | Meaning |
|---|---|
| Grey camera | Phone not connected |
| White camera | Phone connected |
| Red dot | Camera or mic streaming |

The tray menu shows the phone, camera and mic status, and has **Start with Windows**, **Open log** and **Quit**. The log is `PhoneCam\phonecam.log`.

## How it works

```
Phone (PhoneCam app)                             PC (phonecam.exe)
 settings ------------------> TCP 27185 ─┐
 camera -> H.264 encoder ---> TCP 27183 ─┼─ USB (adb forward) ─┬─> ffmpeg decode + rotate -> softcam.dll -> webcam
 mic -> PCM 48 kHz mono ----> TCP 27184 ─┘                     └─> WASAPI -> VB-Cable "CABLE Input" -> mic
```

- The phone app listens on `127.0.0.1` ports 27183 (video), 27184 (audio) and 27185 (control). `phonecam.exe` runs `adb forward` for all three and reconnects on its own when the phone or app restarts.
- Control: the phone sends `settings camon=1 micon=1 cam=0 w=1920 h=1080 rotate=0 mirror=0 name=Xperia+X+Compact` when the PC connects and after every change.
- Video: the PC sends one line, then receives raw H.264 (Annex B, Baseline, no B-frames). A `k` byte from the PC requests a keyframe. Rotation and mirror are applied on the PC by ffmpeg.
- Audio: the PC sends one line, then receives PCM s16le, mono, 48 kHz in 10 ms chunks. The PC keeps a 20 ms buffer. The PC connects only while an app records from the mic: Windows reports each recording app as an active audio session on VB-Cable's recording endpoint, and the log names the apps.
- The webcam is [softcam](https://github.com/tshino/softcam) (MIT) with its own CLSID `{5C1E7A2B-3D4F-4A8E-9B61-7E22D04C913A}`; it registers as `Phone Camera` until the phone's name is applied.
- Renaming: `phonecam.exe --apply-names "<name>"` (run elevated) sets the webcam's `FriendlyName` under `HKLM\SOFTWARE\Classes\CLSID\{860BB310-5D01-11D0-BD3B-00A0C911CE86}\Instance` and the name of VB-Cable's recording endpoint (`CABLE Output` by default).
- `PhoneCam\phonecam.state` remembers the webcam's shape for when the phone is not connected.

## Phone

- Sony Xperia X Compact (F5321), Android 6.0.1, rooted with Magisk.
- The app `local.phonecam` starts at boot as a foreground service.
- The charge limit writes `/sys/class/power_supply/battery/battery_charging_enabled` with root. USB stays connected while charging is paused. If the app is uninstalled while charging is paused, charging comes back on after a reboot.
- Install or update: `adb install -r -g PhoneCam\PhoneCam.apk`

The phone cannot act as a native USB webcam or mic: its kernel has no UVC gadget, and Windows rejects its USB audio mode (`audio_source`, Code 10). That is why the PC needs softcam and VB-Cable.

## PC requirements

- Windows 10, 64-bit apps (the webcam DLL is x64 only).
- VB-Cable: installer in `_buildtools\vbcable\VBCABLE_Setup_x64.exe`.
- `PhoneCam\install.cmd` registers `softcam.dll` (admin) and turns on Start with Windows.
- `adb.exe` and `ffmpeg.exe` next to `phonecam.exe` or on `PATH`.

## Remove

1. `PhoneCam\uninstall.cmd` (removes the webcam and the autostart entry)
2. Settings > Apps > VB-Audio Virtual Cable > Uninstall
3. On the phone: uninstall `PhoneCam`

## Build

| Part | Source | Build | Output |
|---|---|---|---|
| Phone app | `android\` | `powershell android\build.ps1` | `android\PhoneCam.apk` |
| PC app | `windows\phonecam.cpp` | `windows\build.cmd` | `PhoneCam\phonecam.exe`, `PhoneCam\softcam.dll` |

Build output, the toolchain and the signing key are not in git (see `.gitignore`).

### Toolchain

`_buildtools\` holds a portable toolchain, set up once:

| Folder | Contents | Source |
|---|---|---|
| `_buildtools\jdk\<any name>\` | JDK 17 | any JDK 17 build, e.g. Microsoft Build of OpenJDK or Adoptium |
| `_buildtools\sdk\android-14\` | Android build-tools 34 | `https://dl.google.com/android/repository/build-tools_r34-windows.zip` |
| `_buildtools\sdk\android-6.0\` | Android 6.0 platform (`android.jar`) | `https://dl.google.com/android/repository/platform-23_r03.zip` |
| `_buildtools\src\softcam\` | softcam source | `git clone https://github.com/tshino/softcam`, commit `fa38d89`, then `git apply ..\..\..\windows\softcam.patch` |
| `_buildtools\vbcable\` | VB-Cable installer | https://vb-audio.com/Cable/ |

Visual Studio 2022 Build Tools (C++ workload) are also needed.

### softcam.dll

`windows\softcam.patch` gives the webcam its own CLSID and the name `Phone Camera`, so it does not clash with other softcam-based apps. Build `_buildtools\src\softcam\softcam.sln` as Release x64 (it outputs to `dist\`); `windows\build.cmd` links against it and copies `dist\bin\x64\softcam.dll`.

### Signing

`build.ps1` signs with `android\signing.keystore` and creates a new one when it is missing. An APK signed with a different key cannot update the installed app: uninstall PhoneCam on the phone first (`adb uninstall local.phonecam`), which resets its settings.
