# Build

| Part | Source | Build | Output |
|---|---|---|---|
| Phone app | `android\` | `powershell android\build.ps1` | `android\SpareEye.apk` |
| PC app, Windows | `pc\` | `pc\build.cmd` | `SpareEye\spareeye.exe`, `SpareEye\softcam.dll` |
| PC app, Linux | `pc/` | `pc/build.sh` | `SpareEye/spareeye` |

Build output, the toolchain and the signing key are not in git.

## Toolchain

`_buildtools\` holds a portable toolchain, set up once:

| Folder | Contents | Source |
|---|---|---|
| `_buildtools\jdk\<any name>\` | JDK 17 | any JDK 17 build |
| `_buildtools\sdk\android-14\` | Android build-tools 34 | `https://dl.google.com/android/repository/build-tools_r34-windows.zip` |
| `_buildtools\sdk\android-6.0\` | Android 6.0 platform (`android.jar`) | `https://dl.google.com/android/repository/platform-23_r03.zip` |
| `_buildtools\src\softcam\` | softcam source | `git clone https://github.com/tshino/softcam`, commit `fa38d89`, then `git apply ..\..\..\pc\softcam.patch` |
| `_buildtools\vbcable\` | VB-Cable installer | https://vb-audio.com/Cable/ |

Also needed: Rust (stable, `x86_64-pc-windows-msvc`) and Visual Studio 2022 Build Tools (C++ workload).

## Phone app

`build.ps1` compiles against `android.jar` plus build-tools' `core-lambda-stubs.jar`, and `d8` desugars lambdas for Android 6.0. APIs newer than Android 6.0 (`java.util.function`, streams) are not available.

It signs with `android\signing.keystore`, creating one if missing. An APK signed with a different key can't update the installed app: run `adb uninstall local.spareeye` first, which resets its settings.

## PC app

`pc\` is one Rust crate; `cargo test` runs its tests.

- `src\phone.rs`, `state.rs`, `control.rs`, `video.rs`, `audio.rs`, `ui.rs`, `window.rs`: shared by every OS. The phone protocol, shared state, the control, video and audio workers, the log, and the window and tray (egui via eframe, and tray-icon).
- `src\windows\`: the Windows parts. `mod.rs` (processes, wake events, renaming, autostart, UI font), `webcam.rs` (softcam), `mic.rs` (WASAPI, VB-Cable).
- `src/linux/`: the Linux parts. `mod.rs` (processes, wake events, autostart), `webcam.rs` (v4l2loopback), `mic.rs` (PipeWire).

### Linux toolchain

`pc/build.sh` uses `_buildtools/linux/`, with nothing installed globally; gcc and libclang must be present. `pc/build.sh test` runs any other cargo command.

| Folder | Contents |
|---|---|
| `rustup/`, `cargo/` | Rust stable, by `rustup-init --no-modify-path` with `RUSTUP_HOME` and `CARGO_HOME` set to them |
| `sysroot/` | `apt-get download libpipewire-0.3-dev libspa-0.2-dev pkgconf-bin libpkgconf7`, each unpacked with `dpkg -x`; `libpipewire-0.3.so` linked to the system's `libpipewire-0.3.so.0` |

`adb` for `SpareEye/` comes from Google's [platform-tools](https://dl.google.com/android/repository/platform-tools-latest-linux.zip).

## softcam.dll

`pc\softcam.patch` changes softcam so that:

- the webcam has its own CLSID, the name `Phone Camera` until the phone's name is applied, and its own shared-memory and mutex names, so it doesn't clash with other softcam-based apps;
- `scGetConnectionEvent` returns an event signaled when an app opens the webcam, so `spareeye.exe` waits instead of polling;
- its watchdog threads use plain sleeps instead of 1 ms multimedia timers, which held the whole system at 1 ms timer resolution.

Build it with:

```
MSBuild _buildtools\src\softcam\src\softcam\softcam.vcxproj /p:Configuration=Release /p:Platform=x64 /p:SolutionDir=<full path of _buildtools\src\softcam>\
```

It outputs to `_buildtools\src\softcam\dist\`; `pc\build.cmd` links against it and copies `dist\bin\x64\softcam.dll` to `SpareEye\`, along with `LICENSE` and softcam's MIT license (`pc\softcam-LICENSE.txt`).
