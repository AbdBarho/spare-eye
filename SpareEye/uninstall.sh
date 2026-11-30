#!/bin/sh
# Stops SpareEye, turns off start at login, and removes the menu entry and webcam (asks for sudo). The package
# v4l2loopback-dkms stays, as other apps may use it.
cd "$(dirname "$0")"
pkill -x spareeye
./spareeye --autostart off
rm -f ~/.local/share/applications/spareeye.desktop
sudo rm -f /etc/modprobe.d/spareeye.conf /etc/modules-load.d/spareeye.conf
sudo modprobe -r v4l2loopback
