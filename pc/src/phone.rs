//! The phone's protocol: its ports and the settings it reports (see docs/how-it-works.md).

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpStream};

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

pub const VIDEO_PORT: u16 = 27183;
pub const AUDIO_PORT: u16 = 27184;
pub const CONTROL_PORT: u16 = 27185;
pub const AUDIO_RATE: u32 = 48000; // the phone's mic: PCM s16le, mono

/// Connects to one of the phone's ports, which adb forwards to this PC.
pub fn connect(port: u16) -> Option<TcpStream> {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()?;
    stream.set_nodelay(true).ok()?;
    Some(stream)
}

/// A video size the phone's camera can stream, with its frame rates.
#[derive(Clone, PartialEq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    pub fps: Vec<i32>,
}

#[derive(Clone, PartialEq)]
pub struct Settings {
    pub cam_on: bool,
    pub mic_on: bool,
    pub mirror: bool,
    pub cam: i32,
    pub width: i32,
    pub height: i32,
    pub rotate: i32,
    pub fps: i32,
    pub zoom: i32,      // tenths: 10 = 1x
    pub focus: String,  // auto | lock | manual
    pub focus_pos: i32, // manual focus: 0 far to 100 nearest
    pub ae_lock: bool,
    pub awb_lock: bool,
    pub mic_mode: String,
    pub charge_limit: bool,
    pub charge_stop: i32,
    pub cam_error: String,    // why the phone cannot run the camera, if it cannot
    pub charge_error: String, // why the charge limit is not working, if it is not, with how to fix it
    pub name: String,         // the phone's own name, e.g. "Xperia X Compact"
    // what the selected camera can do
    pub modes: Vec<Mode>,
    pub has_af: bool,
    pub has_mf: bool,
    pub has_ae_lock: bool,
    pub has_awb_lock: bool,
    pub max_zoom: i32,  // tenths
    pub min_focus: f32, // nearest focus distance, in diopters
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            cam_on: true,
            mic_on: true,
            mirror: false,
            cam: 0,
            width: 1920,
            height: 1080,
            rotate: 0,
            fps: 30,
            zoom: 10,
            focus: "auto".into(),
            focus_pos: 35,
            ae_lock: false,
            awb_lock: false,
            mic_mode: "standard".into(),
            charge_limit: true,
            charge_stop: 60,
            cam_error: String::new(),
            charge_error: String::new(),
            name: String::new(),
            modes: Vec::new(),
            has_af: false,
            has_mf: false,
            has_ae_lock: false,
            has_awb_lock: false,
            max_zoom: 10,
            min_focus: 0.0,
        }
    }
}

impl Settings {
    /// Reads the phone's "key=value" words (from a "settings ..." or "video ..." line).
    pub fn parse(line: &str) -> Settings {
        let kv: HashMap<&str, &str> = line.split_whitespace().filter_map(|word| word.split_once('=')).collect();
        let text = |key: &str| kv.get(key).copied().unwrap_or("");
        let num = |key: &str, default: i32| text(key).parse().unwrap_or(default);
        let flag = |key: &str, default: bool| num(key, default as i32) != 0;
        let d = Settings::default();
        // modes=1920x1080:15.24.30,1280x720:15.30
        let mode = |m: &str| {
            let (size, rates) = m.split_once(':')?;
            let (width, height) = size.split_once('x')?;
            let fps = rates.split('.').filter_map(|f| f.parse().ok()).collect();
            Some(Mode { width: width.parse().ok()?, height: height.parse().ok()?, fps })
        };
        Settings {
            cam_on: flag("camon", d.cam_on),
            mic_on: flag("micon", d.mic_on),
            mirror: flag("mirror", d.mirror),
            cam: num("cam", d.cam),
            width: num("w", d.width) & !3, // the webcam needs multiples of 4
            height: num("h", d.height) & !3,
            rotate: num("rotate", d.rotate).rem_euclid(360) / 90 * 90,
            fps: num("fps", d.fps),
            zoom: num("zoom", d.zoom),
            focus: kv.get("focus").map_or(d.focus, |v| v.to_string()),
            focus_pos: num("focuspos", d.focus_pos),
            ae_lock: flag("aelock", false),
            awb_lock: flag("awblock", false),
            mic_mode: kv.get("micmode").map_or(d.mic_mode, |v| v.to_string()),
            charge_limit: flag("chargelimit", d.charge_limit),
            charge_stop: num("chargestop", d.charge_stop),
            cam_error: url_decode(text("camerr")),
            charge_error: url_decode(text("chargeerr")),
            name: url_decode(text("name")),
            modes: text("modes").split(',').filter_map(mode).collect(),
            has_af: flag("hasaf", false),
            has_mf: flag("hasmf", false),
            has_ae_lock: flag("hasaelock", false),
            has_awb_lock: flag("hasawblock", false),
            max_zoom: num("maxzoom", d.max_zoom),
            min_focus: text("minfocus").parse().unwrap_or(0.0),
        }
    }

    // The webcam is portrait when the picture is rotated by 90° or 270°.
    pub fn out_width(&self) -> i32 {
        if self.rotate % 180 == 0 { self.width } else { self.height }
    }

    pub fn out_height(&self) -> i32 {
        if self.rotate % 180 == 0 { self.height } else { self.width }
    }

    /// The settings worth logging.
    pub fn describe(&self) -> String {
        let on = |b| if b { "on" } else { "off" };
        let mut error =
            if self.cam_error.is_empty() { String::new() } else { format!(", camera error: {}", self.cam_error) };
        if !self.charge_error.is_empty() {
            error += &format!(", charge limit: {}", self.charge_error);
        }
        format!(
            "camera {}, lens {}, {}x{}, rotate {}, mirror {}, mic {}{error}",
            on(self.cam_on),
            self.cam,
            self.width,
            self.height,
            self.rotate,
            self.mirror as i32,
            on(self.mic_on)
        )
    }
}

pub fn url_decode(v: &str) -> String {
    percent_decode_str(v).decode_utf8_lossy().into_owned()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn url_encode(v: &str) -> String {
    utf8_percent_encode(v, NON_ALPHANUMERIC).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_settings_line() {
        let s = Settings::parse(
            "settings camon=1 cam=0 rotate=270 mirror=1 w=1922 h=1080 fps=30 zoom=28 focus=manual focuspos=40 \
             aelock=1 micon=0 micmode=raw chargelimit=0 chargestop=80 camerr=in%20use chargeerr=no%20root name=Xperia%20X%20Compact \
             modes=1920x1080:10.15.30,1280x720:15.30,bad hasaf=1 maxzoom=80 minfocus=8.333333",
        );
        assert!(
            s.cam_on && s.mirror && s.ae_lock && !s.awb_lock && !s.mic_on && !s.charge_limit && s.has_af && !s.has_mf
        );
        assert_eq!((s.width, s.height, s.rotate, s.out_width(), s.out_height()), (1920, 1080, 270, 1080, 1920));
        assert_eq!(
            (s.zoom, s.focus.as_str(), s.focus_pos, s.mic_mode.as_str(), s.charge_stop),
            (28, "manual", 40, "raw", 80)
        );
        assert_eq!((s.cam_error.as_str(), s.charge_error.as_str()), ("in use", "no root"));
        assert_eq!(s.name, "Xperia X Compact");
        assert_eq!(s.modes.len(), 2);
        assert_eq!((s.modes[1].width, s.modes[1].height, &s.modes[1].fps), (1280, 720, &vec![15, 30]));
        assert_eq!((s.max_zoom, s.min_focus), (80, 8.333333));
    }

    #[test]
    fn missing_values_take_the_defaults() {
        let s = Settings::parse("video cam=1 rotate=-90");
        assert_eq!((s.cam, s.rotate, s.width, s.height, s.fps), (1, 270, 1920, 1080, 30));
        assert!(s == Settings { cam: 1, rotate: 270, ..Settings::default() });
    }

    #[test]
    fn names_survive_the_command_line() {
        let name = "Åsa's \"phone\" 100%";
        assert_eq!(url_decode(&url_encode(name)), name);
        assert!(!url_encode(name).contains([' ', '"']));
    }
}
