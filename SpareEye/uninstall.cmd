@echo off
rem Stops SpareEye, turns off Start with Windows and removes the webcam (asks for admin rights).
rem VB-Cable is removed separately: Settings > Apps > "VB-Audio Virtual Cable".
taskkill /im spareeye.exe /f >nul 2>&1
"%~dp0spareeye.exe" --autostart off
powershell -NoProfile -Command "exit (Start-Process regsvr32 -ArgumentList '/s','/u','\"%~dp0softcam.dll\"' -Verb RunAs -Wait -PassThru).ExitCode" && echo Webcam removed. || echo Webcam removal failed.
pause
