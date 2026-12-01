//! Linux: the webcam is a v4l2loopback device, set up by install.sh.

use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::{Error, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Command;
use std::thread;
use std::time::Duration;

use super::Wake;
use crate::log;

const DEVICE: &str = "/dev/video42"; // as in install.sh
const DEVICE_NR: i32 = 42;
const NAME_FILE: &str = "/sys/class/video4linux/video42/name";
const MODULE_OPTIONS: &str = "/etc/modprobe.d/spareeye.conf"; // as in install.sh
const CONTROL: &str = "/dev/v4l2loopback";

// From linux/videodev2.h and v4l2loopback.c
const VIDIOC_S_FMT: libc::c_ulong = libc::_IOWR::<Format>(b'V' as u32, 5);
const VIDIOC_S_CTRL: libc::c_ulong = libc::_IOWR::<[u32; 2]>(b'V' as u32, 28);
const VIDIOC_DQEVENT: libc::c_ulong = libc::_IOR::<Event>(b'V' as u32, 89);
const VIDIOC_SUBSCRIBE_EVENT: libc::c_ulong = libc::_IOW::<[u32; 8]>(b'V' as u32, 90);
const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const FIELD_NONE: u32 = 1;
const COLORSPACE_SMPTE170M: u32 = 1;
const PIX_FMT: u32 = u32::from_le_bytes(*b"YU12");
const CID_SUSTAIN_FRAMERATE: u32 = 0x0098_F901;
const EVENT_CLIENT_USAGE: u32 = 0x10E0_0001;
const EVENT_SUB_SEND_INITIAL: u32 = 1;

/// v4l2_format with its v4l2_pix_format.
#[repr(C, align(8))]
struct Format {
    kind: u32,
    _align: u32,
    width: u32,
    height: u32,
    pixel_format: u32,
    field: u32,
    bytes_per_line: u32,
    size: u32,
    colorspace: u32,
    _rest: [u32; 43],
}

/// v4l2_event with v4l2loopback's client usage: 1 while an app streams from the device, else 0.
#[repr(C, align(8))]
struct Event {
    kind: u32,
    _align: u32,
    count: u32,
    _rest: [u32; 31],
}

const _: () = assert!(size_of::<Format>() == 208 && size_of::<Event>() == 136);

/// The webcam that apps on this PC see. It shows the frames it is sent, in `PIXEL_FORMAT`.
pub struct Camera {
    device: File,
    black: Vec<u8>,
    used: Cell<bool>,
    pub width: i32,
    pub height: i32,
}

impl Camera {
    pub const PIXEL_FORMAT: &str = "yuv420p"; // an ffmpeg pix_fmt

    /// The webcam with this picture size.
    pub fn open(width: i32, height: i32) -> Result<Camera, String> {
        let device = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(DEVICE)
            .map_err(|e| format!("webcam not set up (run install.sh): {e}"))?;
        let luma = (width * height) as usize;
        let black = [vec![16; luma], vec![128; luma / 2]].concat();
        let camera = Camera { device, black, used: Cell::new(false), width, height };
        let wanted = (width as u32, height as u32, PIX_FMT);
        let mut format = Format {
            kind: BUF_TYPE_VIDEO_OUTPUT,
            _align: 0,
            width: wanted.0,
            height: wanted.1,
            pixel_format: wanted.2,
            field: FIELD_NONE,
            bytes_per_line: wanted.0,
            size: camera.black.len() as u32,
            colorspace: COLORSPACE_SMPTE170M,
            _rest: [0; 43],
        };
        camera.ioctl(VIDIOC_S_FMT, &mut format).map_err(|e| format!("{DEVICE}: {e}"))?;
        if (format.width, format.height, format.pixel_format) != wanted {
            return Err("close the apps using the webcam to change its picture size".into());
        }
        // readers keep getting the last frame between streams
        let sustain = camera.ioctl(VIDIOC_S_CTRL, &mut [CID_SUSTAIN_FRAMERATE, 1]);
        // type, id, flags, reserved
        let mut subscription = [EVENT_CLIENT_USAGE, 0, EVENT_SUB_SEND_INITIAL, 0, 0, 0, 0, 0];
        let subscribed = camera.ioctl(VIDIOC_SUBSCRIBE_EVENT, &mut subscription);
        sustain.and(subscribed).map_err(|e| format!("v4l2loopback too old? {e}"))?;
        Ok(camera)
    }

    fn ioctl<T>(&self, request: libc::c_ulong, arg: &mut T) -> Result<(), Error> {
        ioctl(&self.device, request, arg as *mut T as libc::c_ulong)
    }

    /// The average colour of a frame's `step`² pixels from (x, y), for the preview (BT.601).
    pub fn rgb(frame: &[u8], w: usize, h: usize, x: usize, y: usize, step: usize) -> [u8; 3] {
        let row = |y: usize| frame[y * w + x..][..step].iter().map(|&luma| luma as u32).sum::<u32>();
        let luma = (y..y + step).map(row).sum::<u32>() / (step * step) as u32;
        let luma = 298 * (luma as i32 - 16);
        let chroma = w * h + (y + step / 2) / 2 * (w / 2) + (x + step / 2) / 2;
        let (u, v) = (frame[chroma] as i32 - 128, frame[chroma + w * h / 4] as i32 - 128);
        let channel = |sum: i32| ((luma + sum + 128) >> 8).clamp(0, 255) as u8;
        [channel(409 * v), channel(-100 * u - 208 * v), channel(516 * u)]
    }

    pub fn frame_bytes(&self) -> usize {
        self.black.len()
    }

    pub fn send(&self, frame: &[u8]) {
        if let Err(e) = (&self.device).write_all(frame) {
            log!("ERROR: cannot write to {DEVICE}: {e}");
        }
    }

    pub fn send_black(&self) {
        self.send(&self.black);
    }

    /// Some app streams from the webcam. An app that just started gets a black frame with the
    /// current time: the repeated one keeps the time it was sent.
    pub fn in_use(&self) -> bool {
        let was = self.used.get();
        let mut event = Event { kind: 0, _align: 0, count: 0, _rest: [0; 31] };
        while self.ioctl(VIDIOC_DQEVENT, &mut event).is_ok() {
            if event.kind == EVENT_CLIENT_USAGE {
                self.used.set(event.count != 0);
            }
        }
        if self.used.get() && !was {
            self.send_black();
        }
        self.used.get()
    }

    /// Returns when an app opens the webcam, or when `wake` is set.
    pub fn wait_for_use(&self, wake: &Wake) {
        wake.wait_or(Some(self.device.as_raw_fd()), None);
        self.in_use(); // takes the event, else the next wait returns at once
    }
}

fn ioctl(device: &File, request: libc::c_ulong, arg: libc::c_ulong) -> Result<(), Error> {
    match unsafe { libc::ioctl(device.as_raw_fd(), request, arg) } {
        -1 => Err(Error::last_os_error()),
        _ => Ok(()),
    }
}

// ------------------------------------------------------------------ the webcam's name

/// write_name's result when an app has the webcam open.
pub const IN_USE: i32 = 2;

// From v4l2loopback.h
const CTL_ADD: libc::c_ulong = libc::_IOW::<Config>(b'~' as u32, 1);
const CTL_REMOVE: libc::c_ulong = libc::_IOW::<u32>(b'~' as u32, 2);
const CTL_QUERY: libc::c_ulong = libc::_IOWR::<Config>(b'~' as u32, 3);
const LABEL_BYTES: usize = 31;

/// v4l2_loopback_config.
#[repr(C)]
struct Config {
    output_nr: i32,
    capture_nr: i32,
    label: [u8; LABEL_BYTES + 1],
    _limits: [u32; 8],
}

const _: () = assert!(size_of::<Config>() == 72);

pub fn read_name() -> String {
    fs::read_to_string(NAME_FILE).unwrap_or_default().trim().into()
}

/// True if the webcam carries the phone's name, or is not set up and so has none to change.
pub fn named(phone_name: &str) -> bool {
    let name = read_name();
    name.is_empty() || name == label(phone_name)
}

pub const SUFFIX: &str = " Camera";

/// `name` without the characters that mean something in modprobe.d files, as root writes it to one.
fn plain(name: &str) -> String {
    let plain: String = name.chars().filter(|c| c.is_alphanumeric() || " -_.".contains(*c)).collect();
    match plain.trim() {
        "" => "SpareEye".into(),
        name => name.into(),
    }
}

/// The webcam's name for this phone, cut to what v4l2loopback holds.
pub fn label(phone_name: &str) -> String {
    let mut name = plain(phone_name);
    name.truncate(name.floor_char_boundary(LABEL_BYTES - SUFFIX.len()));
    format!("{}{SUFFIX}", name.trim_end())
}

/// Names the webcam, now and after reboots; needs root. Makes the device again, as its name is fixed.
pub fn write_name(label: &str) -> i32 {
    match rename(label) {
        Ok(()) => 0,
        Err(e) if e.raw_os_error() == Some(libc::EBUSY) => IN_USE,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn module_options(text: &str, label: &str) -> Option<String> {
    const KEY: &str = "card_label=\"";
    let (before, rest) = text.split_once(KEY)?;
    let (_, after) = rest.split_once('"')?;
    Some(format!("{before}{KEY}{label}\"{after}"))
}

fn rename(label: &str) -> Result<(), Error> {
    let control = OpenOptions::new().read(true).write(true).open(CONTROL)?;
    let mut config = Config { output_nr: DEVICE_NR, capture_nr: DEVICE_NR, label: [0; _], _limits: [0; _] };
    ioctl(&control, CTL_QUERY, &raw mut config as libc::c_ulong)?;

    let options = module_options(&fs::read_to_string(MODULE_OPTIONS)?, label);
    fs::write(MODULE_OPTIONS, options.ok_or_else(|| Error::other("no card_label in the module options"))?)?;

    // SpareEye is closing the webcam meanwhile
    let mut tries = 30;
    while let Err(e) = ioctl(&control, CTL_REMOVE, DEVICE_NR as libc::c_ulong) {
        tries -= 1;
        if e.raw_os_error() != Some(libc::EBUSY) || tries == 0 {
            return Err(e);
        }
        thread::sleep(Duration::from_millis(100));
    }
    let mut named = Config { label: [0; _], ..config };
    named.label[..label.len()].copy_from_slice(label.as_bytes());
    let added = ioctl(&control, CTL_ADD, &raw const named as libc::c_ulong);
    if added.is_err() {
        ioctl(&control, CTL_ADD, &raw const config as libc::c_ulong)?;
    }
    let _ = Command::new("udevadm").arg("settle").status(); // until users may open it
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_their_quotes() {
        assert_eq!(plain("Xperia X Compact"), "Xperia X Compact");
        assert_eq!(plain("a\"\ninstall x /bin/sh\\,$(b)\0"), "ainstall x binshb");
        assert_eq!(plain(" \"\n"), "SpareEye");
    }

    #[test]
    fn labels_fit() {
        assert_eq!(label("Xperia X Compact"), "Xperia X Compact Camera");
        assert_eq!(label("A phone with quite a long name"), "A phone with quite a lon Camera");
        assert_eq!(label(&"é".repeat(30)).len(), 31);
    }

    #[test]
    fn module_options_keep_the_rest() {
        let text = "options v4l2loopback video_nr=42 card_label=\"SpareEye Camera\" x=1\n";
        let named = "options v4l2loopback video_nr=42 card_label=\"X Camera\" x=1\n";
        assert_eq!(module_options(text, "X Camera").as_deref(), Some(named));
        assert_eq!(module_options("options v4l2loopback", "X"), None);
    }

    #[test]
    fn yuv_pixels_become_rgb() {
        // 4x2, left half red, right half white
        let frame = [81, 81, 235, 235, 81, 81, 235, 235, 90, 128, 240, 128];
        assert_eq!(Camera::rgb(&frame, 4, 2, 1, 1, 1), [255, 0, 0]);
        assert_eq!(Camera::rgb(&frame, 4, 2, 2, 0, 1), [255, 255, 255]);
    }
}
