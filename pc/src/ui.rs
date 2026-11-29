//! What the tray shows: status, tooltip, icon, menu and the zoom and focus sliders. The OS draws them.

use crate::control;
use crate::state::State;

// ------------------------------------------------------------------ status

pub struct Status {
    pub connected: bool,
    pub streaming: bool,
    pub camera: String,
    pub mic: String,
}

impl Status {
    pub fn of(s: &State) -> Status {
        let p = &s.phone;
        let camera = if !s.webcam_error.is_empty() {
            format!("Error: {}", s.webcam_error)
        } else if !s.connected {
            "Waiting for the phone".into()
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
            "Waiting for the phone".into()
        } else if !p.mic_on {
            "Off".into()
        } else if s.mic_streaming {
            "In use".into()
        } else {
            "Ready, not in use".into()
        };
        Status { connected: s.connected, streaming: s.cam_streaming || s.mic_streaming, camera, mic }
    }

    pub fn tooltip(&self) -> String {
        format!("SpareEye\nCamera: {}\nMic: {}", self.camera, self.mic)
    }
}

/// The tray icon, a camera glyph: grey = phone not connected, white = connected, red dot = streaming.
/// ICON_SIZE² pixels, row by row from the top, 0xAARRGGBB (0 = transparent).
pub const ICON_SIZE: i32 = 32;

pub fn icon_pixels(connected: bool, streaming: bool) -> Vec<u32> {
    let pixel = |i: i32| {
        let (x, y) = (i % ICON_SIZE, i / ICON_SIZE);
        let corner = (x == 2 || x == 21) && (y == 8 || y == 23);
        let body = (2..=21).contains(&x) && (8..=23).contains(&y) && !corner;
        let lens = (22..=29).contains(&x) && y >= 12 - (x - 22) / 2 && y <= 19 + (x - 22) / 2;
        let (dx, dy) = (x as f32 - 11.5, y as f32 - 15.5);
        if streaming && dx * dx + dy * dy <= 20.0 {
            0xFFE53935
        } else if body || lens {
            if connected { 0xFFF2F2F2 } else { 0xFF8A8A8A }
        } else {
            0
        }
    };
    (0..ICON_SIZE * ICON_SIZE).map(pixel).collect()
}

// ------------------------------------------------------------------ text

// Slider positions and labels, as in the phone app (StreamService.zoomFor, distanceText).
// Zoom is logarithmic over 0-100; focus positions are squared onto the lens's diopter range.

fn zoom_for(max_zoom: i32, pos: i32) -> i32 {
    (10.0 * (max_zoom as f64 / 10.0).powf(pos as f64 / 100.0)).round() as i32
}

fn zoom_pos(max_zoom: i32, zoom: i32) -> i32 {
    if max_zoom <= 10 {
        return 0;
    }
    (100.0 * (zoom as f64 / 10.0).ln() / (max_zoom as f64 / 10.0).ln()).round() as i32
}

fn zoom_text(zoom: i32) -> String {
    format!("{}.{}×", zoom / 10, zoom % 10)
}

fn distance_text(min_focus: f32, pos: i32) -> String {
    let diopters = min_focus * (pos * pos) as f32 / 10000.0;
    if diopters < 0.05 {
        return "∞".into();
    }
    let metres = 1.0 / diopters;
    if metres >= 1.0 { format!("{metres:.1} m") } else { format!("{} cm", (metres * 100.0).round()) }
}

fn size_label(w: i32, h: i32) -> String {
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

// ------------------------------------------------------------------ menu

/// What choosing a menu item does.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Phone(String), // sends the phone this command
    ShowAdjust,
    ToggleAutostart,
    OpenLog,
    Quit,
}

pub enum Item {
    Info(String),
    Separator,
    Submenu {
        label: String,
        enabled: bool,
        items: Vec<Item>,
    },
    Choice {
        label: String,
        enabled: bool,
        checked: bool,
        radio: bool, // checked shows as a dot: one of a set of choices
        action: Action,
    },
}

fn submenu(label: &str, enabled: bool, items: Vec<Item>) -> Item {
    Item::Submenu { label: label.into(), enabled, items }
}

/// A check item that flips the phone's on/off setting `key`.
fn toggle(label: &str, key: &str, on: bool, enabled: bool) -> Item {
    let action = Action::Phone(format!("set {key}={}", !on as i32));
    Item::Choice { label: label.into(), enabled, checked: on, radio: false, action }
}

/// One of a set of choices, sending `command` to the phone.
fn choice(label: impl Into<String>, command: impl Into<String>, checked: bool) -> Item {
    choice_if(true, label, command, checked)
}

fn choice_if(enabled: bool, label: impl Into<String>, command: impl Into<String>, checked: bool) -> Item {
    Item::Choice { label: label.into(), enabled, checked, radio: true, action: Action::Phone(command.into()) }
}

fn action(label: &str, action: Action, checked: bool, enabled: bool) -> Item {
    Item::Choice { label: label.into(), enabled, checked, radio: false, action }
}

/// The tray menu: status, every phone setting laid out like the phone app, then "Start with ..."
/// (`autostart_label`), "Open log" and "Quit".
pub fn menu(s: &State, autostart_label: &str, autostart_on: bool) -> Vec<Item> {
    let status = Status::of(s);
    let p = &s.phone;
    let on = p.cam_on;
    let current = p.modes.iter().find(|m| (m.width & !3, m.height & !3) == (p.width, p.height));

    let rotations = [0, 90, 180, 270].map(|r| choice(format!("{r}°"), format!("set rotate={r}"), p.rotate == r));
    let resolutions = p.modes.iter().map(|m| {
        let command = format!("set w={} h={}", m.width, m.height);
        choice(size_label(m.width, m.height), command, current.is_some_and(|c| c == m))
    });
    let rates = current.into_iter().flat_map(|m| &m.fps);
    let rates = rates.map(|f| choice(format!("{f} fps"), format!("set fps={f}"), p.fps == *f));
    let focus = vec![
        choice("Auto", "set focus=auto", p.focus == "auto"),
        choice("Locked", "set focus=lock", p.focus == "lock"),
        choice_if(p.has_mf, "Manual", "set focus=manual", p.focus == "manual"),
    ];
    let camera = vec![
        toggle("On", "camon", on, true),
        Item::Separator,
        submenu("Lens", on, vec![choice("Back", "set cam=0", p.cam == 0), choice("Front", "set cam=1", p.cam == 1)]),
        submenu("Rotation", on, rotations.into()),
        toggle("Mirror", "mirror", p.mirror, on),
        submenu("Resolution", on && !p.modes.is_empty(), resolutions.collect()),
        submenu("Frame rate", on && current.is_some(), rates.collect()),
        Item::Separator,
        action("Zoom and focus...", Action::ShowAdjust, false, on && (p.max_zoom > 10 || p.has_mf)),
        submenu("Focus", on && p.has_af, focus),
        action("Refocus", Action::Phone("refocus".into()), false, on && p.has_af && p.focus == "lock"),
        toggle("Exposure lock", "aelock", p.ae_lock, on && p.has_ae_lock),
        toggle("White balance lock", "awblock", p.awb_lock, on && p.has_awb_lock),
    ];
    let mic_modes = [("Standard", "standard"), ("Raw", "raw"), ("Camcorder", "camcorder")]
        .map(|(label, mode)| choice(label, format!("set micmode={mode}"), p.mic_mode == mode));
    let microphone =
        vec![toggle("On", "micon", p.mic_on, true), Item::Separator, submenu("Mode", p.mic_on, mic_modes.into())];
    let stops =
        [60, 70, 80].map(|pct| choice(format!("{pct}%"), format!("set chargestop={pct}"), p.charge_stop == pct));
    let battery = vec![
        toggle("Charge limit", "chargelimit", p.charge_limit, true),
        submenu("Stop at", p.charge_limit, stops.into()),
    ];

    vec![
        Item::Info(format!("Phone: {}", if status.connected { "connected" } else { "not connected" })),
        Item::Info(format!("Camera: {}", status.camera)),
        Item::Info(format!("Mic: {}", status.mic)),
        Item::Separator,
        submenu("Camera", status.connected, camera),
        submenu("Microphone", status.connected, microphone),
        submenu("Battery", status.connected, battery),
        Item::Separator,
        action(autostart_label, Action::ToggleAutostart, autostart_on, true),
        action("Open log", Action::OpenLog, false, true),
        action("Quit", Action::Quit, false, true),
    ]
}

// ------------------------------------------------------------------ zoom and focus sliders

pub enum Slider {
    Zoom,
    Focus,
}

pub struct SliderView {
    pub enabled: bool,
    pub update: bool, // set the slider to `pos` and its value label to `text`; false: leave both
    pub pos: i32,
    pub text: String,
}

/// The "Zoom and focus" window's two 0-100 sliders. It follows the phone, which may change them too;
/// once the user moves a slider, the phone's echoes of those changes must not move it back, so phone
/// updates are left out until the window is no longer active.
#[derive(Default)]
pub struct Adjust {
    sent_zoom: Option<i32>, // the last positions sent, or the phone's
    sent_focus: Option<i32>,
    active: bool,
    user_moved: bool,
}

impl Adjust {
    /// When the window becomes inactive, the next views sync both sliders again.
    pub fn activated(&mut self, active: bool) {
        self.active = active;
        self.user_moved &= active;
    }

    fn view(&mut self, slider: Slider, enabled: bool, pos: i32, text: String) -> SliderView {
        let update = !(self.active && self.user_moved);
        if update {
            *self.sent(slider) = Some(pos);
        }
        SliderView { enabled, update, pos, text }
    }

    fn sent(&mut self, slider: Slider) -> &mut Option<i32> {
        match slider {
            Slider::Zoom => &mut self.sent_zoom,
            Slider::Focus => &mut self.sent_focus,
        }
    }

    /// Several positions share a zoom: keeps `current_pos` if it means the phone's zoom.
    pub fn zoom(&mut self, s: &State, current_pos: i32) -> SliderView {
        let p = &s.phone;
        let pos = if zoom_for(p.max_zoom, current_pos) == p.zoom { current_pos } else { zoom_pos(p.max_zoom, p.zoom) };
        self.view(Slider::Zoom, s.connected && p.cam_on && p.max_zoom > 10, pos, zoom_text(p.zoom))
    }

    pub fn focus(&mut self, s: &State) -> SliderView {
        let p = &s.phone;
        let enabled = s.connected && p.cam_on && p.has_mf && p.focus == "manual";
        self.view(Slider::Focus, enabled, p.focus_pos, distance_text(p.min_focus, p.focus_pos))
    }

    /// The user moved a slider to `pos`: sends it to the phone and returns the value label's text;
    /// nothing if `pos` was already sent.
    pub fn moved(&mut self, s: &State, slider: Slider, pos: i32) -> Option<String> {
        let p = &s.phone;
        let (command, text) = match slider {
            Slider::Zoom => {
                let zoom = zoom_for(p.max_zoom, pos);
                (format!("set zoom={zoom}"), zoom_text(zoom))
            }
            Slider::Focus => (format!("set focuspos={pos}"), distance_text(p.min_focus, pos)),
        };
        if self.sent(slider).replace(pos) == Some(pos) {
            return None;
        }
        self.user_moved = true;
        control::send(&command);
        Some(text)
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
    fn status_and_menu_follow_the_phone() {
        let mut s = State::default();
        assert_eq!(Status::of(&s).tooltip(), "SpareEye\nCamera: Waiting for the phone\nMic: Waiting for the phone");
        s.connected = true;
        s.cam_streaming = true;
        s.phone =
            Settings::parse("settings rotate=90 w=1280 h=720 modes=1920x1080:15.30,1280x720:30 hasaf=1 focus=lock");
        let status = Status::of(&s);
        assert_eq!((status.camera.as_str(), status.mic.as_str()), ("In use (back, 720x1280)", "Ready, not in use"));

        let items = menu(&s, "Start with Windows", true);
        let Item::Submenu { label, enabled: true, items: camera } = &items[4] else { panic!("no camera menu") };
        assert_eq!(label, "Camera");
        let Item::Submenu { items: sizes, .. } = &camera[5] else { panic!("no resolutions") };
        let checked: Vec<bool> =
            sizes.iter().map(|i| matches!(i, Item::Choice { checked: true, radio: true, .. })).collect();
        assert_eq!(checked, [false, true]);
        let Item::Submenu { items: rates, .. } = &camera[6] else { panic!("no frame rates") };
        assert_eq!(rates.len(), 1);
        // Refocus is available with a locked focus; manual focus needs a lens that has it
        assert!(
            matches!(&camera[10], Item::Choice { enabled: true, radio: false, action: Action::Phone(c), .. } if c == "refocus")
        );
        let Item::Submenu { items: focus, .. } = &camera[9] else { panic!("no focus menu") };
        assert!(matches!(&focus[2], Item::Choice { enabled: false, radio: true, .. }));
        assert!(matches!(&items[8], Item::Choice { checked: true, action: Action::ToggleAutostart, .. }));
    }

    #[test]
    fn sliders_follow_the_phone_until_the_user_moves_one() {
        let mut s = State { connected: true, ..State::default() };
        s.phone = Settings::parse("settings maxzoom=80 zoom=28 hasmf=1 focus=manual focuspos=40 minfocus=8.333333");
        let mut adjust = Adjust::default();
        let zoom = adjust.zoom(&s, 0);
        assert!(zoom.enabled && zoom.update && zoom.pos == 50 && zoom.text == "2.8×");
        assert_eq!(adjust.zoom(&s, 49).pos, 49, "49 is also 2.8×, so the slider stays");
        assert!(adjust.focus(&s).enabled);

        adjust.activated(true);
        assert_eq!(adjust.moved(&s, Slider::Focus, 40), None, "already there");
        assert_eq!(adjust.moved(&s, Slider::Focus, 100).as_deref(), Some("12 cm"));
        assert!(!adjust.focus(&s).update, "the phone's echo does not move the slider back");
        adjust.activated(false);
        assert!(adjust.focus(&s).update);
    }
}
