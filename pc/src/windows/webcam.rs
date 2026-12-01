//! Windows: the webcam is softcam (softcam.dll, a DirectShow source), patched by softcam.patch.

use std::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
use windows_registry::LOCAL_MACHINE;

use super::Wake;

#[link(name = "softcam")]
unsafe extern "C" {
    fn scCreateCamera(width: i32, height: i32, framerate: f32) -> *mut c_void;
    fn scDeleteCamera(camera: *mut c_void);
    fn scSendFrame(camera: *mut c_void, image_bits: *const c_void);
    fn scIsConnected(camera: *mut c_void) -> bool;
    fn scGetConnectionEvent(camera: *mut c_void) -> *mut c_void;
}

/// The webcam that apps on this PC see. It shows the frames it is sent, in `PIXEL_FORMAT`.
pub struct Camera {
    camera: *mut c_void,
    black: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

impl Camera {
    pub const PIXEL_FORMAT: &str = "bgr24"; // an ffmpeg pix_fmt

    /// The webcam with this picture size. Only one can exist at a time.
    pub fn open(width: i32, height: i32) -> Result<Camera, String> {
        let camera = unsafe { scCreateCamera(width, height, 0.0) };
        if camera.is_null() {
            return Err("webcam not registered (run install.cmd)".into());
        }
        Ok(Camera { camera, black: vec![0; (width * height * 3) as usize], width, height })
    }

    /// The average colour of a frame's `step`² pixels from (x, y), for the preview.
    pub fn rgb(frame: &[u8], w: usize, _h: usize, x: usize, y: usize, step: usize) -> [u8; 3] {
        let mut sum = [0; 3];
        for y in y..y + step {
            for bgr in frame[(y * w + x) * 3..][..step * 3].as_chunks::<3>().0 {
                (0..3).for_each(|i| sum[i] += bgr[2 - i] as u32);
            }
        }
        sum.map(|s| (s / (step * step) as u32) as u8)
    }

    pub fn frame_bytes(&self) -> usize {
        self.black.len()
    }

    pub fn send(&self, frame: &[u8]) {
        assert_eq!(frame.len(), self.frame_bytes());
        unsafe { scSendFrame(self.camera, frame.as_ptr().cast()) };
    }

    pub fn send_black(&self) {
        self.send(&self.black);
    }

    /// Some app has the webcam open.
    pub fn in_use(&self) -> bool {
        unsafe { scIsConnected(self.camera) }
    }

    /// Returns when an app opens the webcam, or when `wake` is set.
    pub fn wait_for_use(&self, wake: &Wake) {
        let events = [wake.handle(), HANDLE(unsafe { scGetConnectionEvent(self.camera) })];
        unsafe { WaitForMultipleObjects(&events, false, INFINITE) };
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        unsafe { scDeleteCamera(self.camera) };
    }
}

// DirectShow lists the webcam from a subkey of this category key (named after the name it had at
// registration); the entry is the one whose CLSID value is the webcam's.
const VIDEO_CATEGORY_KEY: &str = r"SOFTWARE\Classes\CLSID\{860BB310-5D01-11D0-BD3B-00A0C911CE86}\Instance";
const WEBCAM_CLSID: &str = "{5C1E7A2B-3D4F-4A8E-9B61-7E22D04C913A}";

fn instance_key() -> Option<String> {
    let category = LOCAL_MACHINE.open(VIDEO_CATEGORY_KEY).ok()?;
    let is_webcam = |entry: &String| {
        let clsid = category.open(entry).and_then(|key| key.get_string("CLSID"));
        clsid.is_ok_and(|clsid| clsid.eq_ignore_ascii_case(WEBCAM_CLSID))
    };
    let entry = category.keys().ok()?.find(is_webcam)?;
    Some(format!(r"{VIDEO_CATEGORY_KEY}\{entry}"))
}

/// The webcam's name in its DirectShow registration, or "".
pub fn read_name() -> String {
    let key = instance_key().and_then(|key| LOCAL_MACHINE.open(key).ok());
    key.and_then(|key| key.get_string("FriendlyName").ok()).unwrap_or_default()
}

pub fn write_name(name: &str) -> bool {
    let key = instance_key().and_then(|key| LOCAL_MACHINE.options().read().write().open(key).ok());
    key.is_some_and(|key| key.set_string("FriendlyName", name).is_ok())
}
