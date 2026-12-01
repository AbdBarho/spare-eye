#!/bin/sh
# Sets up the SpareEye webcam (a v4l2loopback device; asks for sudo), adds SpareEye to the app menu,
# turns on start at login and starts it.
set -e
cd "$(dirname "$0")"
sudo apt-get install -y v4l2loopback-dkms
conf=/etc/modprobe.d/spareeye.conf
label=$(sed -n 's/.*card_label="\([^"]*\)".*/\1/p' $conf 2>/dev/null || true) # SpareEye names it after the phone
echo "options v4l2loopback video_nr=42 exclusive_caps=1 card_label=\"${label:-SpareEye Camera}\"" | sudo tee $conf
echo v4l2loopback | sudo tee /etc/modules-load.d/spareeye.conf
pkill -x spareeye || true
sudo modprobe -r v4l2loopback
sudo modprobe v4l2loopback
udevadm settle
if [ -x spareeye ]; then
    mkdir -p ~/.local/share/applications
    printf '[Desktop Entry]\nType=Application\nName=SpareEye\nIcon=camera-web\nExec="%s/spareeye"\n' "$PWD" \
        > ~/.local/share/applications/spareeye.desktop
    ./spareeye --autostart on
    setsid ./spareeye >/dev/null 2>&1 &
fi
