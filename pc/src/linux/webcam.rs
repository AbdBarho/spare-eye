//! Linux: the webcam is a v4l2loopback device, set up by install.sh.

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{Error, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

use super::Wake;
use crate::log;

const DEVICE: &str = "/dev/video42"; // as in install.sh

// From linux/videodev2.h and v4l2loopback.c
const VIDIOC_S_FMT: libc::c_ulong = 0xC0D0_5605;
const VIDIOC_S_CTRL: libc::c_ulong = 0xC008_561C;
const VIDIOC_DQEVENT: libc::c_ulong = 0x8088_5659;
const VIDIOC_SUBSCRIBE_EVENT: libc::c_ulong = 0x4020_565A;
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
        match unsafe { libc::ioctl(self.device.as_raw_fd(), request, arg as *mut T) } {
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    }

    /// The colour of a frame's pixel (BT.601), for the preview.
    pub fn rgb(frame: &[u8], w: usize, h: usize, x: usize, y: usize) -> [u8; 3] {
        let chroma = w * h + y / 2 * (w / 2) + x / 2;
        let luma = 298 * (frame[y * w + x] as i32 - 16);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv_pixels_become_rgb() {
        // 4x2, left half red, right half white
        let frame = [81, 81, 235, 235, 81, 81, 235, 235, 90, 128, 240, 128];
        assert_eq!(Camera::rgb(&frame, 4, 2, 1, 1), [255, 0, 0]);
        assert_eq!(Camera::rgb(&frame, 4, 2, 2, 0), [255, 255, 255]);
    }
}
