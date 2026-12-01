# Settings

The phone app and the PC window show the same settings. Changes take effect immediately and are kept across restarts.

## Camera

- On/off, lens (back/front), rotation (0°/90°/180°/270°), mirror.
- Resolution and frame rate, from what the selected camera and the phone's encoder support (Xperia X Compact: back up to 3840×2160, front up to 1920×1080, 30 fps). Above 1080p the PC adds one frame (~33 ms) of delay.
- Rotation 90°/270° makes the webcam portrait.

Changing a camera setting restarts the stream (about 1 s). Apps must reopen the camera when the resolution changes or rotation switches between landscape and portrait.

## Zoom, focus and exposure

These apply without restarting the stream.

- Zoom: 1.0-8.0×, digital.
- Focus: Auto (continuous), Locked, or Manual with a focus distance (approximate). Refocus scans once and holds. Needs a camera with autofocus.
- Exposure lock and white balance lock.

Locked values are set once the camera settles after starting (at most 2 s) and held until it restarts.

## Microphone

On/off and mode: Standard, Raw (less processing) or Camcorder. The PC window shows the mic's level.

## Battery

Charge limit on/off and where charging stops (60/70/80 %). Charging resumes 10 % below the limit. Needs root: grant SpareEye in Magisk > Superuser, and turn off Magisk > Settings > Reauthenticate after upgrade, which otherwise drops the grant on every SpareEye update. When the limit can't switch charging (no root, or the phone ignores the switch), the Battery section on the phone and in the PC window says why, and the tray tooltip says "Charge limit not working". Opening the phone app tries again, so a fix takes effect without a restart.

## Phone app

Shows a preview, the status (PC connection, camera, mic, battery) and the settings. Opening or closing it briefly interrupts a running stream. If another app takes the camera, SpareEye shows the error and takes the camera back when it is free.

## PC window

Shows the preview as apps receive it, the status, the settings, **Start with Windows** (Linux: **Start at login**) and **Open log**. The camera streams and the mic is on while the window is open. Closing it or pressing Esc leaves SpareEye in the tray; starting `spareeye.exe` again reopens it.

| Tray icon | Meaning |
|---|---|
| Grey camera | Phone not connected |
| White camera | Phone connected |
| Red dot | Camera or mic streaming |

The log, `SpareEye\spareeye.log`, names the apps that open the mic and the settings changed from the PC.
