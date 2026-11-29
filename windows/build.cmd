@echo off
rem Builds spareeye.exe (from ..\core and this folder) and copies softcam.dll into ..\SpareEye (the portable app folder).
setlocal
set ROOT=%~dp0
set SC=%ROOT%..\_buildtools\src\softcam\dist
set OUT=%ROOT%..\SpareEye
set VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe
for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find VC\Auxiliary\Build\vcvars64.bat`) do set VCVARS=%%i
if not defined VCVARS (echo Visual Studio C++ build tools not found & exit /b 1)
call "%VCVARS%" >nul || exit /b 1
if not exist "%OUT%" mkdir "%OUT%"
if not exist "%ROOT%obj" mkdir "%ROOT%obj"
rem the shared code in ..\core plus the Windows parts here
cl /nologo /O2 /EHsc /std:c++17 /W3 /MT /utf-8 /D_CRT_SECURE_NO_WARNINGS /I"%ROOT%..\core" /I"%SC%\include\softcam" /Fo"%ROOT%obj\\" /Fe"%OUT%\spareeye.exe" "%ROOT%..\core\*.cpp" "%ROOT%*.cpp" /link /SUBSYSTEM:WINDOWS /MANIFEST:EMBED /LIBPATH:"%SC%\lib\x64" || exit /b 1
rem skip the copy when unchanged: the registered DLL is locked while any app has the webcam loaded
fc /b "%SC%\bin\x64\softcam.dll" "%OUT%\softcam.dll" >nul 2>&1 || copy /y "%SC%\bin\x64\softcam.dll" "%OUT%\" >nul
echo Built %OUT%\spareeye.exe
