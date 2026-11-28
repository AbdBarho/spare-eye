@echo off
rem Builds phonecam.exe and copies softcam.dll into ..\PhoneCam (the portable app folder).
setlocal
set ROOT=%~dp0
set SC=%ROOT%..\_buildtools\src\softcam\dist
set OUT=%ROOT%..\PhoneCam
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul || exit /b 1
if not exist "%OUT%" mkdir "%OUT%"
if not exist "%ROOT%obj" mkdir "%ROOT%obj"
cl /nologo /O2 /EHsc /std:c++17 /W3 /MT /utf-8 /I"%SC%\include\softcam" /Fo"%ROOT%obj\\" /Fe"%OUT%\phonecam.exe" "%ROOT%phonecam.cpp" /link /SUBSYSTEM:WINDOWS /LIBPATH:"%SC%\lib\x64" || exit /b 1
rem skip the copy when unchanged: the registered DLL is locked while any app has the webcam loaded
fc /b "%SC%\bin\x64\softcam.dll" "%OUT%\softcam.dll" >nul 2>&1 || copy /y "%SC%\bin\x64\softcam.dll" "%OUT%\" >nul
echo Built %OUT%\phonecam.exe
