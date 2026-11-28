@echo off
rem Removes the "Phone Camera" webcam and the autostart entry. Asks for admin rights.
rem VB-Cable is removed separately: Settings > Apps > "VB-Audio Virtual Cable".
net session >nul 2>&1 || (powershell -NoProfile -Command "Start-Process -Verb RunAs -FilePath '%~f0'" & exit /b)
taskkill /im phonecam.exe /f >nul 2>&1
reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v PhoneCam /f >nul 2>&1
regsvr32 /s /u "%~dp0softcam.dll" && echo "Phone Camera" webcam removed. || echo Webcam removal failed.
pause
