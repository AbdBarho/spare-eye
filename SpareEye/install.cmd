@echo off
rem Registers the SpareEye webcam (softcam.dll; asks for admin rights), turns on Start with Windows
rem and starts SpareEye.
"%~dp0spareeye.exe" --autostart on && echo SpareEye will start with Windows.
powershell -NoProfile -Command "exit (Start-Process regsvr32 -ArgumentList '/s','\"%~dp0softcam.dll\"' -Verb RunAs -Wait -PassThru).ExitCode" && echo Webcam registered. || echo Webcam registration failed.
start "" "%~dp0spareeye.exe"
pause
