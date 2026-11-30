//! The phone's camera into the virtual webcam and the window's preview: H.264 from the phone,
//! decoded, rotated and scaled by ffmpeg. Runs only while an app has the webcam open or the window
//! shows the preview.

use std::io::{self, BufRead, BufReader, Read};
use std::net::Shutdown;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use crate::os::{self, webcam::Camera};
use crate::phone::{self, Settings};
use crate::state::{self, VIDEO_WAKE};
use crate::{log, window};

fn ffmpeg_args(s: &Settings) -> Vec<String> {
    // rotation and mirror as one transform: transpose with flip, or a flip alone
    const TRANSFORMS: [[&str; 2]; 4] = [
        ["", "hflip,"],
        ["transpose=clock,", "transpose=cclock_flip,"],
        ["hflip,vflip,", "vflip,"],
        ["transpose=cclock,", "transpose=clock_flip,"],
    ];
    let transform = TRANSFORMS[(s.rotate / 90) as usize][s.mirror as usize];
    let filter = format!("{transform}scale={}:{},format={}", s.out_width(), s.out_height(), Camera::PIXEL_FORMAT);
    // One decoder thread adds no delay. Above 1080p a single thread cannot keep up with 30 fps
    // (measured ~36 fps max for 4K), so use two, at the cost of one frame of delay.
    let threads = if s.width as i64 * s.height as i64 > 1920 * 1088 { "2" } else { "1" };
    // No "-fflags nobuffer": it drops the packets read while probing, which hold the stream's only
    // keyframe, so nothing would decode until the next one.
    let args = [
        "-hide_banner",
        "-loglevel",
        "fatal",
        "-nostdin",
        "-flags",
        "low_delay",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-threads",
        threads,
        "-f",
        "h264",
        "-i",
        "pipe:0",
        "-vf",
        &filter,
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "pipe:1",
    ];
    args.map(String::from).to_vec()
}

enum Session {
    Ended,
    Failed,
    Reshape,
}

static PREVIEW: AtomicBool = AtomicBool::new(false);

/// Whether the window shows the preview, so the camera streams even if no app uses the webcam.
pub fn want_preview(on: bool) {
    if PREVIEW.swap(on, Ordering::Relaxed) != on {
        VIDEO_WAKE.set();
    }
}

fn preview_wanted() -> bool {
    PREVIEW.load(Ordering::Relaxed)
}

/// Streams the phone's video into the webcam and the preview until neither is wanted or the phone
/// ends the stream (it does when the stream's settings change).
fn session(cam: &Camera, frame: &mut Vec<u8>) -> Session {
    let Some(socket) = phone::connect(phone::VIDEO_PORT) else { return Session::Failed };
    let Ok(reader) = socket.try_clone() else { return Session::Failed };
    let mut phone = BufReader::with_capacity(1 << 16, reader);
    let mut line = String::new();
    if phone.read_line(&mut line).is_err() || !line.starts_with("video ") {
        return Session::Failed;
    }
    let stream = Settings::parse(&line); // what this stream is
    if (stream.out_width(), stream.out_height()) != (cam.width, cam.height) {
        // settings changed just now: take the stream's shape
        state::update(|s| {
            (s.phone.width, s.phone.height, s.phone.rotate) = (stream.width, stream.height, stream.rotate)
        });
        return Session::Reshape;
    }

    // ffmpeg's output pipe has room for a whole frame
    let started = (|| {
        let (h264_out, h264_in) = os::pipe(1 << 20)?;
        let (frames_out, frames_in) = os::pipe(frame.len())?;
        let mut command = Command::new(state::ffmpeg());
        command.args(ffmpeg_args(&stream)).stdin(h264_out).stdout(frames_in).stderr(Stdio::null());
        let child = os::spawn(&mut command)?;
        io::Result::Ok((child, h264_in, frames_out))
    })();
    let (mut ffmpeg, mut h264_in, mut frames_out) = match started {
        Ok(started) => started,
        Err(e) => {
            log!("cannot start ffmpeg ({}): {e}", state::ffmpeg().display());
            return Session::Failed;
        }
    };
    // ends, closing ffmpeg's input, when the phone or ffmpeg does
    let feeder = thread::spawn(move || io::copy(&mut phone, &mut h264_in));

    let mut delivered = false;
    let mut in_use = false; // an app gets the frames
    let t0 = Instant::now();
    while frames_out.read_exact(frame).is_ok() {
        if !delivered {
            delivered = true;
            log!("camera streaming {}x{}, first frame after {} ms", cam.width, cam.height, t0.elapsed().as_millis());
        }
        if cam.in_use() != in_use {
            in_use = !in_use;
            log!("webcam {}", if in_use { "opened by an application" } else { "closed by all applications" });
            state::update(|s| s.cam_streaming = in_use);
            if !in_use {
                cam.send_black(); // what the next app sees first
            }
        }
        if in_use {
            cam.send(frame);
        }
        let preview = preview_wanted();
        if preview {
            window::show_frame(frame, cam.width, cam.height);
        }
        if !in_use && !preview {
            break;
        }
    }

    let _ = socket.shutdown(Shutdown::Both); // ends the feeder's read
    let _ = ffmpeg.kill(); // and its write
    let _ = feeder.join();
    let _ = ffmpeg.wait();
    window::clear_frame();
    if in_use {
        state::update(|s| s.cam_streaming = false);
    }
    if delivered { Session::Ended } else { Session::Failed }
}

pub fn worker() {
    let mut cam: Option<Camera> = None;
    let mut frame = Vec::new();
    let mut failures = 0;
    loop {
        let s = state::get();
        let want = s.connected && s.phone.cam_on && s.phone.cam_error.is_empty();
        // The webcam's shape follows the phone's resolution and rotation.
        let (width, height) = (s.phone.out_width(), s.phone.out_height());
        if cam.as_ref().is_none_or(|c| (c.width, c.height) != (width, height)) {
            cam = None; // the earlier webcam goes first
            match Camera::open(width, height) {
                Ok(new) => {
                    state::update(|s| s.webcam_error.clear());
                    log!("webcam shape {width}x{height}");
                    frame = vec![0; new.frame_bytes()];
                    new.send_black();
                    cam = Some(new);
                }
                Err(error) => {
                    log!("ERROR: cannot create the webcam: {error}");
                    state::update(|s| s.webcam_error = error);
                    VIDEO_WAKE.wait(Some(std::time::Duration::from_secs(10)));
                    continue;
                }
            }
        }
        let cam = cam.as_ref().expect("the webcam was just made");
        if !want || !(cam.in_use() || preview_wanted()) {
            cam.wait_for_use(&VIDEO_WAKE); // until an app opens the webcam or the state changes
            failures = 0;
            continue;
        }
        let result = session(cam, &mut frame);
        cam.send_black();
        if let Session::Failed = result {
            failures += 1;
            if failures == 1 {
                log!("camera: no picture from the phone, retrying");
            }
            VIDEO_WAKE.wait(Some(state::backoff(failures)));
        } else {
            failures = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_mirrors_in_one_filter() {
        let s = Settings { rotate: 90, mirror: true, width: 1280, height: 720, ..Settings::default() };
        let args = ffmpeg_args(&s);
        assert!(args.contains(&format!("transpose=cclock_flip,scale=720:1280,format={}", Camera::PIXEL_FORMAT)));
        let threads = |s: &Settings| ffmpeg_args(s)[11].clone();
        assert_eq!(threads(&s), "1");
        assert_eq!(threads(&Settings { width: 3840, height: 2160, ..s }), "2");
    }
}
