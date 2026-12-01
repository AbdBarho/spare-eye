//! The window and the tray icon. The window is one screen: the preview with the picture controls
//! under it, and the camera, mic, battery and app settings beside it. It exists only while open;
//! the tray icon stays and opens it again.

use std::cell::RefCell;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use std::{fmt, mem, thread};

use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Color32, ColorImage, ComboBox, FontFamily, FontId, Frame, Key, Layout,
    Margin, Panel, Rect, RichText, ScrollArea, Sense, StrokeKind, TextStyle, TextureHandle, TextureOptions, Ui,
    ViewportCommand, WidgetText, vec2,
};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::os::{self, Wake, webcam::Camera};
use crate::state::{self, State};
use crate::ui::{self, PhoneSlider, Status};
use crate::{audio, control, log};

// What the tray, other threads and later copies of SpareEye ask for. They set a flag, then wake
// the window if it is open, else the tray's wait in `run`.
static SHOW: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);
static CONTEXT: Mutex<Option<egui::Context>> = Mutex::new(None); // while the window is open
static WAKE: LazyLock<Wake> = LazyLock::new(Wake::new);

/// Redraws the window and tray. Called after every change of the state, on any thread.
pub fn state_changed() {
    WAKE.set();
    if let Some(ctx) = &*CONTEXT.lock().unwrap() {
        ctx.request_repaint();
    }
}

/// Draws the window once; a request without a delay draws it twice.
fn redraw() {
    if let Some(ctx) = &*CONTEXT.lock().unwrap() {
        ctx.request_repaint_after(Duration::from_nanos(1));
    }
}

/// Opens the window, or brings it to the front. Called on any thread.
pub fn show() {
    SHOW.store(true, Ordering::Relaxed);
    state_changed();
}

fn quit() {
    QUIT.store(true, Ordering::Relaxed);
    state_changed();
}

/// The option that starts SpareEye in the tray, without its window: autostart passes it.
pub const TRAY_ONLY: &str = "--tray";

pub fn set_autostart(on: bool) {
    os::set_autostart(on, TRAY_ONLY);
}

/// A later copy of SpareEye connects to the first one here, which then shows its window.
const INSTANCE_PORT: u16 = 27186;

/// False if SpareEye is already running; with `show`, that copy then opens its window.
pub fn single_instance(show: bool) -> bool {
    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, INSTANCE_PORT)) else {
        if show {
            os::allow_foreground();
            let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, INSTANCE_PORT)).and_then(|mut s| s.write_all(b"show"));
        }
        return false;
    };
    thread::spawn(move || listener.incoming().flatten().for_each(|_| self::show()));
    true
}

// ------------------------------------------------------------------ preview frames

/// The latest webcam frame, handed from the video worker to the window by swapping buffers.
struct Handoff {
    frame: Vec<u8>,
    width: usize,
    height: usize,
    news: News,
}

enum News {
    None,
    Frame,
    Clear, // the stream ended: the preview goes blank
}

static PREVIEW: Mutex<Handoff> = Mutex::new(Handoff { frame: Vec::new(), width: 0, height: 0, news: News::None });

/// Gives the window a webcam frame (`width` × `height`), taking an earlier buffer in its
/// place. Called on the video worker's thread, which then reads the next frame into `frame`.
pub fn show_frame(frame: &mut Vec<u8>, width: i32, height: i32) {
    let bytes = frame.len();
    let mut preview = PREVIEW.lock().unwrap();
    mem::swap(&mut preview.frame, frame);
    (preview.width, preview.height, preview.news) = (width as usize, height as usize, News::Frame);
    drop(preview);
    frame.resize(bytes, 0);
    redraw();
}

pub fn clear_frame() {
    PREVIEW.lock().unwrap().news = News::Clear;
    state_changed();
}

/// The preview's longest side at most, in pixels: enough for the window, small enough to upload
/// every frame.
const PREVIEW_MAX: usize = 1280;

/// A webcam frame as an image no larger than PREVIEW_MAX, shrunk by averaging blocks of pixels.
fn preview_image(frame: &[u8], w: usize, h: usize) -> ColorImage {
    let step = w.max(h).div_ceil(PREVIEW_MAX).max(1);
    let (pw, ph) = (w / step, h / step);
    let mut pixels = Vec::with_capacity(pw * ph);
    for y in 0..ph {
        for x in 0..pw {
            let [r, g, b] = Camera::rgb(frame, w, h, x * step, y * step, step);
            pixels.push(Color32::from_rgb(r, g, b));
        }
    }
    ColorImage::new([pw, ph], pixels)
}

// ------------------------------------------------------------------ widgets

const SIDE_WIDTH: f32 = 380.0;
const LABEL_WIDTH: f32 = 92.0; // the first column of every settings grid
const VALUE_WIDTH: f32 = 64.0; // a slider's value label

fn set(key: &str, value: impl fmt::Display) {
    control::send(&format!("set {key}={value}"));
}

/// An on/off switch, as on the phone.
fn switch(ui: &mut Ui, on: bool) -> egui::Response {
    let size = vec2(2.0, 1.0) * ui.spacing().interact_size.y;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, ui.is_enabled(), on, ""));
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, on);
        let visuals = ui.style().interact_selectable(&response, on);
        let radius = 0.5 * rect.height();
        ui.painter().rect(rect, radius, visuals.bg_fill, visuals.bg_stroke, StrokeKind::Inside);
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        ui.painter().circle(egui::pos2(x, rect.center().y), 0.75 * radius, visuals.bg_fill, visuals.fg_stroke);
    }
    response
}

/// A switch for the phone's on/off setting `key`.
fn phone_switch(ui: &mut Ui, key: &str, on: bool) {
    if switch(ui, on).clicked() {
        set(key, !on as i32);
    }
}

/// One choice of the phone's setting `key`, as a button that shows whether it is chosen.
fn choice<T: PartialEq + fmt::Display>(ui: &mut Ui, key: &str, current: &T, label: impl Into<WidgetText>, value: T) {
    if ui.add(Button::new(label).selected(value == *current)).clicked() && value != *current {
        set(key, value);
    }
}

/// The phone's setting `key` as a row of choices: (label, value).
fn choices<T: PartialEq + fmt::Display, L: Into<WidgetText>>(
    ui: &mut Ui,
    key: &str,
    current: T,
    options: impl IntoIterator<Item = (L, T)>,
) {
    row(ui, |ui| options.into_iter().for_each(|(label, value)| choice(ui, key, &current, label, value)));
}

/// Buttons side by side, close together.
fn row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        add(ui);
    });
}

/// A section's title, with the switch for the phone's setting `key` at the right when it has one.
fn heading(ui: &mut Ui, title: &str, switch: Option<(&str, bool)>) {
    ui.horizontal(|ui| {
        ui.heading(title);
        if let Some((key, on)) = switch {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| phone_switch(ui, key, on));
        }
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().weak());
}

/// The mic's level (0-1) as a bar.
fn meter(ui: &mut Ui, level: f32) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ui.spacing().interact_size.y), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Meter, ui.is_enabled(), "Microphone level"));
    let bar = rect.shrink2(vec2(0.0, (rect.height() - 8.0) / 2.0));
    ui.painter().rect_filled(bar, 4.0, ui.visuals().widgets.inactive.bg_fill);
    let color = match level {
        0.95.. => Color32::from_rgb(0xE5, 0x39, 0x35),
        0.8.. => Color32::from_rgb(0xF9, 0xA8, 0x25),
        _ => Color32::from_rgb(0x43, 0xA0, 0x47),
    };
    let filled = bar.with_max_x(bar.left() + bar.width() * level);
    ui.painter().with_clip_rect(filled.intersect(ui.clip_rect())).rect_filled(bar, 4.0, color);
}

fn grid(id: &str) -> egui::Grid {
    egui::Grid::new(id).num_columns(2).spacing([12.0, 8.0]).min_col_width(LABEL_WIDTH)
}

/// A grid row for the phone's setting `key`: label, 0-100 slider and the value's `text`.
/// `value_of` turns a slider position into the setting's value.
fn slider_row(
    ui: &mut Ui,
    label: &str,
    key: &str,
    enabled: bool,
    slider: &mut PhoneSlider,
    value_of: impl Fn(i32) -> i32,
    text: impl Fn(i32) -> String,
) {
    ui.add_enabled_ui(enabled, |ui| ui.label(label));
    ui.add_enabled_ui(enabled, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - VALUE_WIDTH - 12.0).max(100.0);
        ui.horizontal(|ui| {
            let response = ui.add(egui::Slider::new(&mut slider.pos, 0..=100).show_value(false));
            let sent = response.changed().then(|| value_of(slider.pos));
            if let Some(value) = sent {
                set(key, value);
            }
            slider.drawn(response.dragged() || response.has_focus(), sent);
            ui.label(text(slider.pos));
        });
    });
    ui.end_row();
}

// ------------------------------------------------------------------ the tray icon

struct Tray {
    icon: TrayIcon,
    shows: RefCell<Status>,
}

impl Tray {
    fn new() -> Result<Tray, Box<dyn std::error::Error>> {
        let open = MenuItem::new("Open SpareEye", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::with_items(&[&open, &PredefinedMenuItem::separator(), &quit])?;
        let (open, quit) = (open.id().clone(), quit.id().clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if event.id == open {
                show();
            } else if event.id == quit {
                self::quit();
            }
        })));
        TrayIconEvent::set_event_handler(Some(|event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show();
            }
        }));
        let icon = TrayIconBuilder::new().with_menu(Box::new(menu)).with_menu_on_left_click(false).build()?;
        Ok(Tray { icon, shows: RefCell::default() })
    }

    /// Shows `status` in the icon and its tooltip, if it changed.
    fn update(&self, status: Status) {
        if status == *self.shows.borrow() {
            return;
        }
        let icon = tray_icon::Icon::from_rgba(ui::icon_rgba(status.connected, status.streaming), ICON, ICON);
        let _ = self.icon.set_icon(icon.ok());
        let _ = self.icon.set_tooltip(Some(status.tooltip()));
        *self.shows.borrow_mut() = status;
    }
}

const ICON: u32 = ui::ICON_SIZE as u32;

// ------------------------------------------------------------------ the window

const METER_EVERY: Duration = Duration::from_millis(50);

struct App<'t> {
    tray: &'t Tray,
    state: Arc<State>,
    status: Status,
    zoom: PhoneSlider,
    focus: PhoneSlider,
    preview: Option<TextureHandle>,
    autostart: bool,
    level: f32,     // of the mic, falling slowly
    frame: Vec<u8>, // the frame shown, swapped with the video worker's
}

impl App<'_> {
    fn settings(&mut self, ui: &mut Ui) {
        let Self { state: s, status, autostart, level, .. } = self;
        let p = &s.phone;
        ui.add_enabled_ui(s.connected, |ui| {
            heading(ui, "Camera", Some(("camon", p.cam_on)));
            let current = p.modes.iter().find(|m| (m.width & !3, m.height & !3) == (p.width, p.height));
            ui.add_enabled_ui(p.cam_on, |ui| {
                grid("camera").show(ui, |ui| {
                    ui.label("Lens");
                    choices(ui, "cam", p.cam, [("Back", 0), ("Front", 1)]);
                    ui.end_row();

                    ui.label("Rotation");
                    choices(ui, "rotate", p.rotate, [0, 90, 180, 270].map(|r| (format!("{r}°"), r)));
                    ui.end_row();

                    ui.label("Mirror");
                    phone_switch(ui, "mirror", p.mirror);
                    ui.end_row();

                    ui.label("Resolution");
                    ui.add_enabled_ui(!p.modes.is_empty(), |ui| {
                        let text = current.map(|m| ui::size_label(m.width, m.height)).unwrap_or_default();
                        let combo = ComboBox::from_id_salt("resolution").selected_text(text);
                        combo.width(ui.available_width()).show_ui(ui, |ui| {
                            for m in &p.modes {
                                let label = ui::size_label(m.width, m.height);
                                if ui.selectable_label(current == Some(m), label).clicked() && current != Some(m) {
                                    control::send(&format!("set w={} h={}", m.width, m.height));
                                }
                            }
                        });
                    });
                    ui.end_row();

                    ui.label("Frame rate");
                    let rates = current.map(|m| m.fps.as_slice()).unwrap_or_default();
                    choices(ui, "fps", p.fps, rates.iter().map(|&f| (format!("{f} fps"), f)));
                    ui.end_row();
                });
            });
            note(
                ui,
                "Apps on the PC reopen the camera when its shape changes (rotation between landscape and \
                 portrait, or resolution).",
            );

            ui.add_space(20.0);
            heading(ui, "Microphone", Some(("micon", p.mic_on)));
            if status.mic != ui::WAITING {
                ui.label(RichText::new(&status.mic).weak());
            }
            ui.add_enabled_ui(p.mic_on, |ui| {
                grid("microphone").show(ui, |ui| {
                    ui.label("Mode");
                    let modes = [("Standard", "standard"), ("Raw", "raw"), ("Camcorder", "camcorder")];
                    choices(ui, "micmode", p.mic_mode.as_str(), modes);
                    ui.end_row();

                    ui.label("Level");
                    meter(ui, *level);
                    ui.end_row();
                });
            });

            ui.add_space(20.0);
            heading(ui, "Battery", None);
            if !status.charge_error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &status.charge_error);
            }
            grid("battery").show(ui, |ui| {
                ui.label("Charge limit");
                phone_switch(ui, "chargelimit", p.charge_limit);
                ui.end_row();

                ui.label("Stop at");
                ui.add_enabled_ui(p.charge_limit, |ui| {
                    choices(ui, "chargestop", p.charge_stop, [60, 70, 80].map(|pct| (format!("{pct}%"), pct)));
                });
                ui.end_row();
            });
            note(ui, "Charging resumes 10% below the limit.");
        });

        ui.add_space(20.0);
        ui.separator();
        ui.add_space(8.0);
        grid("app").show(ui, |ui| {
            ui.label(os::AUTOSTART_LABEL);
            if switch(ui, *autostart).clicked() {
                set_autostart(!*autostart);
                *autostart = os::autostart_enabled();
            }
            ui.end_row();
        });
        if ui.button("Open log").clicked() {
            os::open_file(state::log_path());
        }
    }

    fn picture_controls(&mut self, ui: &mut Ui) {
        let Self { state: s, zoom, focus, .. } = self;
        let p = &s.phone;
        let focused = ui.input(|i| i.viewport().focused.unwrap_or(false));
        let max_zoom = p.max_zoom;
        let zoom_of = |pos| ui::zoom_for(max_zoom, pos);
        zoom.follow(p.zoom, zoom_of, |zoom| ui::zoom_pos(max_zoom, zoom), focused);
        focus.follow(p.focus_pos, |pos| pos, |pos| pos, focused);

        ui.add_enabled_ui(s.connected && p.cam_on, |ui| {
            grid("picture").show(ui, |ui| {
                slider_row(ui, "Zoom", "zoom", max_zoom > 10, zoom, zoom_of, |pos| ui::zoom_text(zoom_of(pos)));

                ui.add_enabled_ui(p.has_af, |ui| ui.label("Focus"));
                ui.add_enabled_ui(p.has_af, |ui| {
                    row(ui, |ui| {
                        let focus = p.focus.as_str();
                        choice(ui, "focus", &focus, "Auto", "auto");
                        choice(ui, "focus", &focus, "Locked", "lock");
                        ui.add_enabled_ui(p.has_mf, |ui| choice(ui, "focus", &focus, "Manual", "manual"));
                        ui.add_space(12.0);
                        if ui.add_enabled(focus == "lock", Button::new("Refocus")).clicked() {
                            control::send("refocus");
                        }
                    });
                });
                ui.end_row();

                let manual = p.has_mf && p.focus == "manual";
                slider_row(
                    ui,
                    "Distance",
                    "focuspos",
                    manual,
                    focus,
                    |pos| pos,
                    |pos| ui::distance_text(p.min_focus, pos),
                );

                ui.add_enabled_ui(p.has_ae_lock || p.has_awb_lock, |ui| ui.label("Lock"));
                ui.horizontal(|ui| {
                    let locks = [
                        ("Exposure", "aelock", p.ae_lock, p.has_ae_lock),
                        ("White balance", "awblock", p.awb_lock, p.has_awb_lock),
                    ];
                    for (label, key, locked, has) in locks {
                        ui.add_enabled_ui(has, |ui| {
                            phone_switch(ui, key, locked);
                            ui.label(label);
                        });
                        ui.add_space(16.0);
                    }
                });
                ui.end_row();
            });
        });
        note(ui, "Locked focus, exposure and white balance are set when the camera starts, then held.");
    }

    /// The webcam's picture, as large as fits, with the camera's status under it; the status
    /// alone while there is no picture.
    fn preview(&self, ui: &mut Ui) {
        let camera = &self.status.camera;
        let status = if camera == ui::WAITING { camera.clone() } else { format!("Camera: {camera}") };
        let caption = ui.text_style_height(&TextStyle::Body) + 8.0;
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let p = &self.state.phone;
        let size = self.preview.as_ref().map_or(vec2(p.out_width() as f32, p.out_height() as f32), |t| t.size_vec2());
        let fit = area.size() - vec2(0.0, caption);
        let size = size * (fit.x / size.x).min(fit.y / size.y);
        let rect = Align2::CENTER_CENTER.align_size_within_rect(size, Rect::from_min_size(area.min, fit));
        let painter = ui.painter();
        painter.rect_filled(rect, 6.0, Color32::BLACK);
        match &self.preview {
            Some(texture) => {
                egui::Image::new(texture).corner_radius(6.0).paint_at(ui, rect);
                let at = egui::pos2(rect.left(), rect.bottom() + 6.0);
                let color = ui.visuals().weak_text_color();
                painter.text(at, Align2::LEFT_TOP, status, TextStyle::Body.resolve(ui.style()), color);
            }
            None => {
                let font = FontId::proportional(16.0);
                painter.text(rect.center(), Align2::CENTER_CENTER, status, font, Color32::from_gray(200));
            }
        }
    }

    /// Takes the video worker's latest frame into the preview.
    fn take_frame(&mut self, ctx: &egui::Context) {
        let mut handoff = PREVIEW.lock().unwrap();
        match mem::replace(&mut handoff.news, News::None) {
            News::None => {}
            News::Clear => self.preview = None,
            News::Frame => {
                mem::swap(&mut handoff.frame, &mut self.frame);
                let (w, h) = (handoff.width, handoff.height);
                drop(handoff);
                let image = preview_image(&self.frame, w, h);
                match &mut self.preview {
                    Some(texture) => texture.set(image, TextureOptions::LINEAR),
                    None => self.preview = Some(ctx.load_texture("preview", image, TextureOptions::LINEAR)),
                }
            }
        }
    }
}

impl eframe::App for App<'_> {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if QUIT.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let visible = !ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if SHOW.load(Ordering::Relaxed) {
            let front = visible && ctx.input(|i| i.viewport().focused.unwrap_or(false));
            if front || os::can_raise_window() {
                SHOW.store(false, Ordering::Relaxed);
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Close); // `run` opens it again
            }
        }
        state::update(|s| s.window_visible = visible);
        let state = state::get();
        if !Arc::ptr_eq(&state, &self.state) {
            self.status = Status::of(&state);
            self.tray.update(Status::of(&state));
            self.state = state;
        }
        let fall = ctx.input(|i| i.unstable_dt).min(0.1); // per second
        self.level = audio::take_level().max(self.level - fall);
        if visible && audio::wanted(&self.state) {
            ctx.request_repaint_after(METER_EVERY);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.take_frame(&ctx);
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let side = Frame::side_top_panel(ui.style()).inner_margin(Margin::same(20));
        Panel::right("settings").resizable(false).exact_size(SIDE_WIDTH).frame(side).show(ui, |ui| {
            ScrollArea::vertical().show(ui, |ui| self.settings(ui));
        });
        let central = Frame::central_panel(ui.style()).inner_margin(Margin::same(20));
        CentralPanel::default().frame(central).show(ui, |ui| {
            let controls = Frame::NONE.inner_margin(Margin { top: 16, ..Margin::ZERO });
            Panel::bottom("picture").resizable(false).show_separator_line(false).frame(controls).show(ui, |ui| {
                self.picture_controls(ui);
            });
            self.preview(ui);
        });
    }
}

/// The OS's UI font, and sizes and spacing for a settings window.
fn style(ctx: &egui::Context) {
    if let Some((font, index)) = os::ui_font() {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("os".into(), Arc::new(egui::FontData { index, ..egui::FontData::from_owned(font) }));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "os".into());
        ctx.set_fonts(fonts);
    }
    ctx.all_styles_mut(|style| {
        use FontFamily::Proportional;
        style.text_styles = [
            (TextStyle::Heading, FontId::new(18.0, Proportional)),
            (TextStyle::Body, FontId::new(14.0, Proportional)),
            (TextStyle::Button, FontId::new(14.0, Proportional)),
            (TextStyle::Small, FontId::new(12.0, Proportional)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(10.0, 4.0);
        style.spacing.interact_size.y = 24.0;
    });
}

/// Opens the window and returns when it is closed.
fn open_window(tray: &Tray) {
    let icon = egui::IconData { rgba: ui::icon_rgba(true, false), width: ICON, height: ICON };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SpareEye")
            .with_app_id("spareeye")
            .with_icon(icon)
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([860.0, 600.0]),
        centered: true,
        ..Default::default()
    };
    let opened = eframe::run_native(
        "SpareEye",
        options,
        Box::new(|cc| {
            style(&cc.egui_ctx);
            *CONTEXT.lock().unwrap() = Some(cc.egui_ctx.clone());
            Ok(Box::new(App {
                tray,
                state: Arc::default(), // `logic` takes the current one
                status: Status::default(),
                zoom: PhoneSlider::default(),
                focus: PhoneSlider::default(),
                preview: None,
                autostart: os::autostart_enabled(),
                level: 0.0,
                frame: Vec::new(),
            }))
        }),
    );
    *CONTEXT.lock().unwrap() = None;
    // the streams go on while `run` opens the window again
    let reopens = opened.is_ok() && SHOW.load(Ordering::Relaxed) && !QUIT.load(Ordering::Relaxed);
    state::update(|s| s.window_visible = reopens);
    if !reopens {
        let mut preview = PREVIEW.lock().unwrap();
        (preview.frame, preview.news) = (Vec::new(), News::None);
    }
    if let Err(e) = opened {
        log!("ERROR: cannot open the window: {e}");
        os::error_box(&format!("SpareEye cannot open its window: {e}"));
    }
}

/// Runs the tray icon until Quit, opening the window when asked; `show` opens it at the start.
pub fn run(show: bool) {
    let tray = match Tray::new() {
        Ok(tray) => tray,
        Err(e) => {
            log!("ERROR: cannot add the tray icon: {e}");
            return os::error_box(&format!("SpareEye cannot add its tray icon: {e}"));
        }
    };
    SHOW.fetch_or(show, Ordering::Relaxed);
    loop {
        tray.update(Status::of(&state::get()));
        if QUIT.load(Ordering::Relaxed) {
            break;
        }
        if SHOW.swap(false, Ordering::Relaxed) {
            open_window(&tray);
        } else {
            os::wait_handling_messages(&WAKE);
        }
    }
}
