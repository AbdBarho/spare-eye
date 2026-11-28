@echo off
rem Registers the "Phone Camera" webcam (softcam.dll) and starts PhoneCam with Windows.
rem Asks for admin rights for the webcam registration.
net session >nul 2>&1 || (powershell -NoProfile -Command "Start-Process -Verb RunAs -FilePath '%~f0'" & exit /b)
regsvr32 /s "%~dp0softcam.dll" && echo "Phone Camera" webcam registered. || echo Webcam registration failed.
reg add "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v PhoneCam /t REG_SZ /d "\"%~dp0phonecam.exe\"" /f >nul && echo PhoneCam will start with Windows.
pause
