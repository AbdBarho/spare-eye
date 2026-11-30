#!/bin/sh
# Sets up the SpareEye webcam (a v4l2loopback device; asks for sudo), turns on start at login and
# starts SpareEye.
set -e
cd "$(dirname "$0")"
sudo apt-get install -y v4l2loopback-dkms
echo 'options v4l2loopback video_nr=42 exclusive_caps=1 card_label="SpareEye Camera"' | sudo tee /etc/modprobe.d/spareeye.conf
echo v4l2loopback | sudo tee /etc/modules-load.d/spareeye.conf
pkill -x spareeye || true
sudo modprobe -r v4l2loopback
sudo modprobe v4l2loopback
udevadm settle
if [ -x spareeye ]; then
    ./spareeye --autostart on
    setsid ./spareeye >/dev/null 2>&1 &
fi
