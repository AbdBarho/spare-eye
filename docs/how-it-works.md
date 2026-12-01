# How it works

```
Phone (SpareEye app)                             PC (spareeye.exe)
 settings ------------------> TCP 27185 ─┐
 camera -> H.264 encoder ---> TCP 27183 ─┼─ USB (adb forward) ─┬─> ffmpeg decode + rotate -> softcam.dll -> webcam
 mic -> PCM 48 kHz mono ----> TCP 27184 ─┘                     └─> WASAPI -> VB-Cable "CABLE Input" -> mic
```

The phone can't be a native USB webcam or mic (no UVC gadget in its kernel, and Windows rejects its USB audio mode), so the PC uses softcam and VB-Cable.

## Phone

- The app `local.spareeye` runs as a foreground service, started at boot, listening on `127.0.0.1` ports 27183 (video), 27184 (audio) and 27185 (control).
- The camera stays open while the PC stream or the app's preview uses it.
- The charge limit writes `/sys/class/power_supply/battery/battery_charging_enabled` with root (the Xperia X Compact's path) and re-checks it, so the limit holds if something else changes it. Each write runs `su -c 'id -u && echo N > ...'`: no uid 0 means root was refused, and the switch is read back to confirm it changed. If the app is uninstalled while charging is paused, charging resumes after a reboot.

## PC on Windows

- `spareeye.exe` runs `adb forward` for the three ports, starts the phone's service, and reconnects when the phone or app restarts.
- The adb server `spareeye.exe` starts keeps running after it exits: killing the server mid-transfer may hang the connection to the phone.
- The video connection opens only while an app has the webcam open or the window is open; the audio connection only while an app records from the mic or the window is open (Windows reports each recording app as an audio session on VB-Cable's endpoint).
- The webcam is [softcam](https://github.com/tshino/softcam) (MIT, see [softcam-LICENSE.txt](../pc/softcam-LICENSE.txt)), patched (see [build.md](build.md#softcamdll)).
- `SpareEye\spareeye.state` remembers the webcam's shape for when the phone is not connected.
- A running copy listens on localhost port 27186, so starting a second copy opens the first one's window.

Command-line options:

- `--apply-names <url-encoded name>` (elevated): sets the webcam's `FriendlyName` under `HKLM\SOFTWARE\Classes\CLSID\{860BB310-5D01-11D0-BD3B-00A0C911CE86}\Instance` and the name of VB-Cable's recording endpoint.
- `--autostart on|off`: the Start with Windows entry (used by `install.cmd` and `uninstall.cmd`).

## PC on Linux

Differences from Windows:

- The webcam is the v4l2loopback device `/dev/video42`. v4l2loopback's client-usage event says when an app starts or stops streaming from it, and its `sustain_framerate` repeats the last frame between streams.
- The mic is a PipeWire source that exists while `spareeye` runs. PipeWire reports it streaming while an app records.
- Changing the picture size waits until apps close the webcam.
- `--apply-names <url-encoded name>` (run as root with pkexec): writes the webcam's name to `/etc/modprobe.d/spareeye.conf` and makes `/dev/video42` again with it. The mic is renamed without root.
- Wayland apps can't raise their own window, so showing an open SpareEye window reopens it.

## Protocol

### Control (27185)

The phone sends a `settings` line when the PC connects and whenever something changes:

```
settings camon=1 cam=0 rotate=0 mirror=0 w=1920 h=1080 fps=30 zoom=10 focus=auto focuspos=35 aelock=0 awblock=0 micon=1 micmode=standard chargelimit=1 chargestop=60 camerr= chargeerr= name=Xperia%20X%20Compact modes=1920x1080:10.15.30,1280x720:10.15.30 hasaf=1 hasmf=1 hasaelock=1 hasawblock=1 maxzoom=80 minfocus=8.333333
```

- `camerr`: set while the phone can't run the camera; the PC waits instead of retrying.
- `chargeerr`: set while the charge limit can't switch charging, with the fix; the PC shows it.
- `modes`, `has...`, `maxzoom` and `minfocus` (nearest focus, in diopters) describe the selected camera.
- `zoom` is in tenths (10 = 1×).
- `focuspos` runs from 0 (far) to 100 (nearest focus), squared onto the lens's diopter range so 0.3-2 m get most of it.

The PC sends `set key=value ...` (any settings key; invalid values are ignored) and `refocus`.

### Video (27183)

One header line, `video cam=0 w=1920 h=1080 fps=30 rotate=0 mirror=0`, then raw H.264 (Annex B, Baseline, keyframe first and every 60 s). The phone closes the connection when any header value changes, and the PC reconnects. Rotation and mirror are applied on the PC by ffmpeg.

### Audio (27184)

PCM s16le, mono, 48 kHz, in 10 ms chunks. The PC buffers 20 ms.
