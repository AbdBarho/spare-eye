//! Linux: the mic is a PipeWire source that lives as long as the app. PipeWire runs it only while
//! an app records from it.

use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::sync::Mutex;
use std::thread;

use pipewire as pw;
use pw::spa::param::audio::{AudioFormat, AudioInfoRaw};
use pw::spa::pod::{Object, Pod, Value, serialize::PodSerializer};
use pw::spa::sys::{SPA_AUDIO_CHANNEL_MONO, SPA_PARAM_EnumFormat, SPA_TYPE_OBJECT_Format};
use pw::stream::{Stream, StreamFlags, StreamState};

use super::Wake;
use crate::phone::AUDIO_RATE;
use crate::state::AUDIO_WAKE;
use crate::{audio, log};

const CUSHION: usize = AUDIO_RATE as usize * 2 * 20 / 1000; // 20 ms

/// The phone's audio on its way into the mic.
struct Feed {
    phone: TcpStream, // non-blocking
    queue: Vec<u8>,
    playing: bool, // false until the cushion has filled
    received: bool,
    open: bool,
}

static FEED: Mutex<Option<Feed>> = Mutex::new(None);
static ERROR: Mutex<String> = Mutex::new(String::new());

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
        *FEED.lock().unwrap() = Some(Feed { phone, queue: Vec::new(), playing: false, received: false, open: true });
        let mut started = Some(started);
        loop {
            let (received, open) = FEED.lock().unwrap().as_ref().map_or((false, false), |f| (f.received, f.open));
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
    let was = (feed.received, feed.open);
    let mut chunk = [0; 4096];
    while feed.open {
        match feed.phone.read(&mut chunk) {
            Ok(0) => feed.open = false,
            Ok(n) => {
                feed.queue.extend_from_slice(&chunk[..n]);
                feed.received = true;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(_) => feed.open = false,
        }
    }
    if feed.queue.len() > out.len() + 3 * CUSHION {
        // keep the delay bounded, dropping whole samples only
        feed.queue.drain(..(feed.queue.len() - out.len() - CUSHION) & !1);
    }
    // after running dry, play again once the cushion is back
    let needed = if feed.playing { out.len() } else { out.len() + CUSHION };
    feed.playing = feed.queue.len() >= needed;
    if feed.playing {
        out.copy_from_slice(&feed.queue[..out.len()]);
        feed.queue.drain(..out.len());
    }
    if (feed.received, feed.open) != was {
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
    let stream = pw::stream::StreamBox::new(
        &core,
        "SpareEye Mic",
        pw::properties::properties! {
            *pw::keys::MEDIA_CLASS => "Audio/Source",
            *pw::keys::NODE_NAME => "spareeye-mic",
            *pw::keys::NODE_DESCRIPTION => "SpareEye Mic",
            *pw::keys::NODE_LATENCY => "480/48000",
        },
    )?;
    let quit = main_loop.clone();
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed(move |_, _, _, new| {
            audio::mic_use_changed(new == StreamState::Streaming, || "an application".into());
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
    main_loop.run();
    Ok(())
}
