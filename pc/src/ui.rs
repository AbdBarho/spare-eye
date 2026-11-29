//! What the window and tray show, apart from drawing: status texts, the icon, value labels and how
//! the zoom and focus sliders follow the phone.

use crate::state::State;

// ------------------------------------------------------------------ status

/// The camera's and mic's status before the phone connects.
pub const WAITING: &str = "Waiting for the phone";

#[derive(PartialEq, Default)]
pub struct Status {
    pub connected: bool,
    pub streaming: bool,
    pub camera: String,
    pub mic: String,
    pub charge_error: String, // from the phone, empty while the charge limit works
}

impl Status {
    pub fn of(s: &State) -> Status {
        let p = &s.phone;
        let camera = if !s.webcam_error.is_empty() {
            format!("Error: {}", s.webcam_error)
        } else if !s.connected {
            WAITING.into()
        } else if !p.cam_on {
            "Off".into()
        } else if !p.cam_error.is_empty() {
            format!("Phone: {}", p.cam_error)
        } else if s.cam_streaming {
            let lens = if p.cam == 0 { "back" } else { "front" };
            format!("In use ({lens}, {}x{})", p.out_width(), p.out_height())
        } else {
            "Ready, not in use".into()
        };
        let mic = if !s.mic_error.is_empty() {
            format!("Error: {}", s.mic_error)
        } else if !s.connected {
            WAITING.into()
        } else if !p.mic_on {
            "Off".into()
        } else if s.mic_streaming {
            "In use".into()
        } else {
            "Ready, not in use".into()
        };
        let charge_error = if s.connected { p.charge_error.clone() } else { String::new() };
        Status { connected: s.connected, streaming: s.cam_streaming || s.mic_streaming, camera, mic, charge_error }
    }

    pub fn tooltip(&self) -> String {
        // Windows cuts tooltips at 127 characters, so the charge error gets a short line.
        let charge = if self.charge_error.is_empty() { "" } else { "\nCharge limit not working" };
        format!("SpareEye\nCamera: {}\nMic: {}{charge}", self.camera, self.mic)
    }
}

/// The tray and window icon, a camera glyph: grey = phone not connected, white = connected, red dot =
/// streaming. ICON_SIZE² pixels, row by row from the top, as RGBA bytes.
pub const ICON_SIZE: i32 = 32;

pub fn icon_rgba(connected: bool, streaming: bool) -> Vec<u8> {
    let pixel = |i: i32| {
        let (x, y) = (i % ICON_SIZE, i / ICON_SIZE);
        let corner = (x == 2 || x == 21) && (y == 8 || y == 23);
        let body = (2..=21).contains(&x) && (8..=23).contains(&y) && !corner;
        let lens = (22..=29).contains(&x) && y >= 12 - (x - 22) / 2 && y <= 19 + (x - 22) / 2;
        let (dx, dy) = (x as f32 - 11.5, y as f32 - 15.5);
        if streaming && dx * dx + dy * dy <= 20.0 {
            [0xE5, 0x39, 0x35, 0xFF]
        } else if body || lens {
            if connected { [0xF2, 0xF2, 0xF2, 0xFF] } else { [0x8A, 0x8A, 0x8A, 0xFF] }
        } else {
            [0; 4]
        }
    };
    (0..ICON_SIZE * ICON_SIZE).flat_map(pixel).collect()
}

// ------------------------------------------------------------------ text

// Slider positions and labels, as in the phone app (StreamService.zoomFor, distanceText).
// Zoom is logarithmic over 0-100; focus positions are squared onto the lens's diopter range.

pub fn zoom_for(max_zoom: i32, pos: i32) -> i32 {
    (10.0 * (max_zoom as f64 / 10.0).powf(pos as f64 / 100.0)).round() as i32
}

pub fn zoom_pos(max_zoom: i32, zoom: i32) -> i32 {
    if max_zoom <= 10 {
        return 0;
    }
    (100.0 * (zoom as f64 / 10.0).ln() / (max_zoom as f64 / 10.0).ln()).round() as i32
}

pub fn zoom_text(zoom: i32) -> String {
    format!("{}.{}×", zoom / 10, zoom % 10)
}

pub fn distance_text(min_focus: f32, pos: i32) -> String {
    let diopters = min_focus * (pos * pos) as f32 / 10000.0;
    if diopters < 0.05 {
        return "∞".into();
    }
    let metres = 1.0 / diopters;
    if metres >= 1.0 { format!("{metres:.1} m") } else { format!("{} cm", (metres * 100.0).round()) }
}

pub fn size_label(w: i32, h: i32) -> String {
    let shape = if w * 9 == h * 16 {
        "16:9"
    } else if w * 3 == h * 4 {
        "4:3"
    } else if w * 2 == h * 3 {
        "3:2"
    } else {
        ""
    };
    let name = match (shape, h) {
        ("16:9", 2160) => "4K, ",
        ("16:9", 1080) => "1080p, ",
        ("16:9", 720) => "720p, ",
        _ => "",
    };
    if shape.is_empty() { format!("{w} × {h}") } else { format!("{w} × {h}  ({name}{shape})") }
}

// ------------------------------------------------------------------ zoom and focus sliders

/// A 0-100 slider for a phone setting (zoom or focus distance) that the phone may change too. It
/// follows the phone, except while the user holds it and until the phone reports the last value sent
/// from it: the phone echoes each value on the way, and those echoes must not move it back.
#[derive(Default)]
pub struct PhoneSlider {
    pub pos: i32,
    held: bool,
    sent: Option<i32>, // the last value sent that the phone has not reported yet
}

impl PhoneSlider {
    /// Follows the phone's `value`. `value_of` and `pos_of` convert between positions and values;
    /// several positions may mean one value, so the position stays while it means `value`. Out of
    /// `focused` windows, the phone wins even if it never reported the value sent.
    pub fn follow(&mut self, value: i32, value_of: impl Fn(i32) -> i32, pos_of: impl Fn(i32) -> i32, focused: bool) {
        if self.sent == Some(value) || !focused {
            self.sent = None;
        }
        if !self.held && self.sent.is_none() && value_of(self.pos) != value {
            self.pos = pos_of(value);
        }
    }

    /// After drawing: whether the user holds the slider, and the value sent if they moved it.
    pub fn drawn(&mut self, held: bool, sent: Option<i32>) {
        self.held = held;
        if sent.is_some() {
            self.sent = sent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phone::Settings;

    #[test]
    fn slider_texts() {
        assert_eq!((zoom_for(80, 0), zoom_for(80, 50), zoom_for(80, 100)), (10, 28, 80));
        assert_eq!((zoom_pos(80, 28), zoom_pos(10, 10)), (50, 0));
        assert_eq!(zoom_text(28), "2.8×");
        assert_eq!(distance_text(8.333333, 0), "∞");
        assert_eq!(distance_text(8.333333, 30), "1.3 m");
        assert_eq!(distance_text(8.333333, 100), "12 cm");
        assert_eq!(size_label(1920, 1080), "1920 × 1080  (1080p, 16:9)");
        assert_eq!(size_label(1440, 1080), "1440 × 1080  (4:3)");
        assert_eq!(size_label(1000, 999), "1000 × 999");
    }

    #[test]
    fn status_follows_the_phone() {
        let mut s = State::default();
        assert_eq!(Status::of(&s).tooltip(), "SpareEye\nCamera: Waiting for the phone\nMic: Waiting for the phone");
        s.connected = true;
        s.cam_streaming = true;
        s.phone = Settings::parse("settings rotate=90 w=1280 h=720");
        let status = Status::of(&s);
        assert_eq!((status.camera.as_str(), status.mic.as_str()), ("In use (back, 720x1280)", "Ready, not in use"));
        s.webcam_error = "webcam not registered".into();
        assert_eq!(Status::of(&s).camera, "Error: webcam not registered");
        s.phone = Settings::parse("settings chargeerr=no%20root");
        assert_eq!(Status::of(&s).charge_error, "no root");
        assert!(Status::of(&s).tooltip().ends_with("\nCharge limit not working"));
        s.connected = false; // a disconnected phone's last error is stale
        assert_eq!(Status::of(&s).charge_error, "");
    }

    #[test]
    fn sliders_follow_the_phone_but_not_its_echoes() {
        let (zoom_of, pos_of) = (|pos| zoom_for(80, pos), |zoom| zoom_pos(80, zoom));
        let mut zoom = PhoneSlider::default();
        zoom.follow(28, zoom_of, pos_of, true);
        assert_eq!(zoom.pos, 50);
        zoom.pos = 49;
        zoom.follow(28, zoom_of, pos_of, true);
        assert_eq!(zoom.pos, 49, "49 is also 2.8×, so the slider stays");

        let same = |v| v;
        let mut focus = PhoneSlider { pos: 40, ..PhoneSlider::default() };
        focus.drawn(true, Some(100));
        focus.follow(60, same, same, true);
        assert_eq!(focus.pos, 40, "held by the user");
        focus.pos = 100;
        focus.drawn(false, None);
        focus.follow(60, same, same, true);
        assert_eq!(focus.pos, 100, "an echo of an earlier value does not move it back");
        focus.follow(100, same, same, true);
        focus.follow(70, same, same, true);
        assert_eq!(focus.pos, 70, "after the phone reported the value sent, it follows again");

        focus.drawn(false, Some(20));
        focus.follow(70, same, same, false);
        assert_eq!(focus.pos, 70, "out of focus the phone wins");
    }
}
