//! Linux: the mic is a PipeWire source, named after the phone, that lives as long as the app. PipeWire
//! runs it only while an app records from it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::TcpStream;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};
use std::thread;

use pipewire as pw;
use pw::spa::param::audio::{AudioFormat, AudioInfoRaw};
use pw::spa::pod::{Object, Pod, Value, serialize::PodSerializer};
use pw::spa::sys::{SPA_AUDIO_CHANNEL_MONO, SPA_PARAM_EnumFormat, SPA_TYPE_OBJECT_Format};
use pw::stream::{Stream, StreamFlags, StreamState};

use super::{Wake, webcam};
use crate::phone::AUDIO_RATE;
use crate::state::AUDIO_WAKE;
use crate::{audio, log};

const CUSHION: usize = AUDIO_RATE as usize * 2 * 20 / 1000; // 20 ms

struct Feed {
    input: audio::Feed,
    playing: bool, // false until the cushion has filled
    received: bool,
}

static FEED: Mutex<Option<Feed>> = Mutex::new(None);
static ERROR: Mutex<String> = Mutex::new(String::new());

/// Before the phone tells its name, the mic goes by the webcam's.
static NAME: LazyLock<Mutex<String>> = LazyLock::new(|| {
    let webcam = webcam::read_name();
    Mutex::new(super::mic_name(webcam.strip_suffix(webcam::SUFFIX).unwrap_or("SpareEye")))
});
static RENAME: Mutex<Option<pw::channel::Sender<String>>> = Mutex::new(None);

pub fn name() -> String {
    NAME.lock().unwrap().clone()
}

pub fn set_name(name: String) {
    *NAME.lock().unwrap() = name.clone();
    if let Some(rename) = &*RENAME.lock().unwrap() {
        let _ = rename.send(name);
    }
}

/// The nodes (by name) and links (from, to) in PipeWire, to tell which apps record.
#[derive(Default)]
struct Graph {
    nodes: HashMap<u32, String>,
    links: HashMap<u32, (u32, u32)>,
}

impl Graph {
    fn add(&mut self, global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>) {
        let Some(props) = global.props else { return };
        let node = |key| props.get(key).and_then(|id| id.parse().ok());
        match global.type_ {
            pw::types::ObjectType::Node => {
                let keys = [*pw::keys::APP_NAME, *pw::keys::NODE_DESCRIPTION, *pw::keys::NODE_NAME];
                if let Some(name) = keys.iter().find_map(|key| props.get(key)) {
                    self.nodes.insert(global.id, name.into());
                }
            }
            pw::types::ObjectType::Link => {
                if let (Some(from), Some(to)) = (node(*pw::keys::LINK_OUTPUT_NODE), node(*pw::keys::LINK_INPUT_NODE)) {
                    self.links.insert(global.id, (from, to));
                }
            }
            _ => {}
        }
    }

    fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.links.remove(&id);
    }

    /// The apps that record from `node`.
    fn recorders(&self, node: u32) -> String {
        let readers = self.links.values().filter(|link| link.0 == node).map(|link| link.1);
        let mut names: Vec<&str> = readers.filter_map(|reader| self.nodes.get(&reader)).map(String::as_str).collect();
        names.sort();
        names.dedup();
        if names.is_empty() { "an application".into() } else { names.join(", ") }
    }
}

/// The microphone that apps on this PC see, fed with the phone's PCM (s16le, mono, AUDIO_RATE).
pub struct Mic;

impl Mic {
    pub fn new() -> Mic {
        thread::spawn(|| {
            let error = match run() {
                Ok(()) => "PipeWire closed the mic, restart SpareEye".into(),
                Err(e) => format!("PipeWire: {e}"),
            };
            log!("ERROR: mic: {error}");
            *ERROR.lock().unwrap() = error;
            audio::mic_use_changed(false, String::new);
            AUDIO_WAKE.set();
        });
        Mic
    }

    pub fn ready(&mut self) -> Result<(), String> {
        let error = ERROR.lock().unwrap().clone();
        if error.is_empty() { Ok(()) } else { Err(error) }
    }

    /// Plays the phone's audio from `phone` into the mic until the phone closes the connection or
    /// the mic is no longer wanted. Calls `started` when audio first arrives. True if any arrived.
    pub fn play(&self, phone: TcpStream, wake: &Wake, started: impl FnOnce()) -> bool {
        if phone.set_nonblocking(true).is_err() {
            return false;
        }
        *FEED.lock().unwrap() = Some(Feed { input: audio::Feed::new(phone), playing: false, received: false });
        let mut started = Some(started);
        loop {
            let (received, open) = FEED.lock().unwrap().as_ref().map_or((false, false), |f| (f.received, f.input.open));
            if received && let Some(started) = started.take() {
                started();
            }
            if !open || !audio::mic_wanted() {
                break;
            }
            wake.wait(None);
        }
        *FEED.lock().unwrap() = None;
        started.is_none()
    }
}

/// Fills `out` from the phone, or with silence while too little has arrived.
fn fill(out: &mut [u8]) {
    out.fill(0);
    let mut feed = FEED.lock().unwrap();
    let Some(feed) = feed.as_mut() else { return };
    let was = (feed.received, feed.input.open);
    feed.received |= feed.input.receive();
    feed.input.bound(out.len() + 3 * CUSHION, out.len() + CUSHION);
    // after running dry, play again once the cushion is back
    let queue = &mut feed.input.queue;
    let needed = if feed.playing { out.len() } else { out.len() + CUSHION };
    feed.playing = queue.len() >= needed;
    if feed.playing {
        out.copy_from_slice(&queue[..out.len()]);
        queue.drain(..out.len());
    }
    if (feed.received, feed.input.open) != was {
        AUDIO_WAKE.set();
    }
}

fn process(stream: &Stream) {
    let Some(mut buffer) = stream.dequeue_buffer() else { return };
    let wanted = buffer.requested() as usize * 2;
    let Some(data) = buffer.datas_mut().first_mut() else { return };
    let mut size = 0;
    if let Some(out) = data.data() {
        size = if wanted == 0 { out.len() } else { wanted.min(out.len()) };
        fill(&mut out[..size]);
    }
    let chunk = data.chunk_mut();
    *chunk.offset_mut() = 0;
    *chunk.stride_mut() = 2;
    *chunk.size_mut() = size as u32;
}

/// Provides the mic until PipeWire ends the connection.
fn run() -> Result<(), pw::Error> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let (rename, renames) = pw::channel::channel();
    *RENAME.lock().unwrap() = Some(rename);
    let graph = Rc::new(RefCell::new(Graph::default()));
    let registry = core.get_registry_rc()?;
    let (added, removed) = (graph.clone(), graph.clone());
    let _watcher = registry
        .add_listener_local()
        .global(move |global| added.borrow_mut().add(global))
        .global_remove(move |id| removed.borrow_mut().remove(id))
        .register();
    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "SpareEye Mic",
        pw::properties::properties! {
            *pw::keys::MEDIA_CLASS => "Audio/Source",
            *pw::keys::NODE_NAME => "spareeye-mic",
            *pw::keys::NODE_DESCRIPTION => name(),
            *pw::keys::NODE_LATENCY => "480/48000",
        },
    )?;
    let quit = main_loop.clone();
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed(move |stream, _, _, new| {
            audio::mic_use_changed(new == StreamState::Streaming, || graph.borrow().recorders(stream.node_id()));
            if matches!(new, StreamState::Error(_) | StreamState::Unconnected) {
                quit.quit();
            }
        })
        .process(|stream, _| process(stream))
        .register()?;

    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::S16LE);
    info.set_rate(AUDIO_RATE);
    info.set_channels(1);
    let mut position = [0; pw::spa::param::audio::MAX_CHANNELS];
    position[0] = SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    let format =
        Value::Object(Object { type_: SPA_TYPE_OBJECT_Format, id: SPA_PARAM_EnumFormat, properties: info.into() });
    let format = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &format).expect("a format").0.into_inner();
    let mut params = [Pod::from_bytes(&format).expect("a format")];
    stream.connect(pw::spa::utils::Direction::Output, None, StreamFlags::MAP_BUFFERS, &mut params)?;
    let named = stream.clone();
    let _renames = renames.attach(main_loop.loop_(), move |name: String| {
        let props = pw::properties::properties! { *pw::keys::NODE_DESCRIPTION => name };
        unsafe { pw::sys::pw_stream_update_properties(named.as_raw_ptr(), props.dict().as_raw_ptr()) };
    });
    main_loop.run();
    Ok(())
}
