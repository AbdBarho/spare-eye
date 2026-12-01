# SpareEye

Uses an Android phone as a USB webcam and microphone for a Windows or Ubuntu PC. Written for a rooted Sony Xperia X Compact (Android 6.0.1).

The phone streams only while an app on the PC uses the camera or mic. Settings live on the phone and can be changed in the SpareEye app on the phone or in the SpareEye window on the PC.

## Requirements

- Phone: Android 6.0 or later, USB debugging on. Root is needed only for the charge limit (see [docs/settings.md](docs/settings.md#battery)).
- Windows: Windows 10 64-bit, [VB-Cable](https://vb-audio.com/Cable/), and `adb.exe` and `ffmpeg.exe` next to `spareeye.exe` or on `PATH`.
- Linux: Ubuntu with PipeWire, and `adb` and `ffmpeg` next to `spareeye` or on `PATH`.

## Install on Windows

1. Install VB-Cable.
2. Install the phone app: `adb install -r -g SpareEye\SpareEye.apk`
3. Run `SpareEye\install.cmd`. It registers the webcam (asks for admin rights), turns on Start with Windows and starts SpareEye.

## Install on Linux

1. Install the phone app: `adb install -r -g SpareEye/SpareEye.apk`
2. Run `SpareEye/install.sh`. It sets up the webcam (v4l2loopback, asks for sudo), adds SpareEye to the app menu, turns on start at login and starts SpareEye.

The webcam is a v4l2loopback device: its module options affect other apps that use v4l2loopback, such as OBS, and one app at a time can use it. Apps that take cameras from PipeWire (e.g. GNOME Camera) may not list it.

## Use

Keep the phone plugged in by USB; it can stay locked. In any app, choose **`<phone name>` Camera** and **`<phone name>` Mic**. The phone name is its Bluetooth name; when it changes, SpareEye asks for admin rights once to rename both devices, and apps need a restart to show the new name. On Linux it asks for the webcam only, and not while an app uses the webcam (then the name changes after a reboot).

SpareEye stays in the tray. Click the tray icon to open the window with the preview and all settings. See [docs/settings.md](docs/settings.md).

## Remove

1. Run `SpareEye\uninstall.cmd` (Linux: `SpareEye/uninstall.sh`).
2. Windows: uninstall VB-Audio Virtual Cable in Settings > Apps.
3. Uninstall SpareEye on the phone.

## More

- [docs/settings.md](docs/settings.md): the phone app, the PC window and the tray.
- [docs/how-it-works.md](docs/how-it-works.md): architecture and protocol.
- [docs/build.md](docs/build.md): building from source.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). The webcam is built from [softcam](https://github.com/tshino/softcam), MIT, see [pc/softcam-LICENSE.txt](pc/softcam-LICENSE.txt).
