@echo off
rem Builds spareeye.exe and copies it, softcam.dll and both licenses into ..\SpareEye (the portable app folder).
setlocal
set ROOT=%~dp0
set SC=%ROOT%..\_buildtools\src\softcam\dist
set OUT=%ROOT%..\SpareEye
rem from this folder, so that cargo reads .cargo\config.toml
pushd "%ROOT%"
cargo build --release || exit /b 1
popd
if not exist "%OUT%" mkdir "%OUT%"
copy /y "%ROOT%target\release\spareeye.exe" "%OUT%\" >nul || exit /b 1
rem skip the copy when unchanged: the registered DLL is locked while any app has the webcam loaded
fc /b "%SC%\bin\x64\softcam.dll" "%OUT%\softcam.dll" >nul 2>&1 || copy /y "%SC%\bin\x64\softcam.dll" "%OUT%\" >nul
copy /y "%ROOT%..\LICENSE" "%OUT%\LICENSE.txt" >nul || exit /b 1
copy /y "%ROOT%softcam-LICENSE.txt" "%OUT%\" >nul || exit /b 1
echo Built %OUT%\spareeye.exe
