//! The phone's mic into the virtual mic while an app on the PC records from it, and its level into the
//! window while that is open.

use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::os::mic::Mic;
use crate::state::{self, AUDIO_WAKE, State};
use crate::{log, phone};

/// An app records from the phone's mic.
pub fn mic_wanted() -> bool {
    let s = state::get();
    wanted(&s) && s.mic_in_use
}

/// The phone's mic is heard, by an app or by the window's meter.
pub fn wanted(s: &State) -> bool {
    s.connected && s.phone.mic_on && (s.mic_in_use || s.window_visible)
}

/// The phone's audio on its way into the mic.
pub struct Feed {
    pub phone: TcpStream, // non-blocking
    pub queue: Vec<u8>,
    pub open: bool,
}

impl Feed {
    pub fn new(phone: TcpStream) -> Feed {
        Feed { phone, queue: Vec::new(), open: true }
    }

    /// Takes what has arrived. True if anything did.
    pub fn receive(&mut self) -> bool {
        let mut chunk = [0; 4096];
        let mut received = false;
        while self.open {
            match self.phone.read(&mut chunk) {
                Ok(0) => self.open = false,
                Ok(n) => {
                    heard(&chunk[..n]);
                    self.queue.extend_from_slice(&chunk[..n]);
                    received = true;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => self.open = false,
            }
        }
        received
    }

    /// Keeps the delay bounded: above `limit` bytes only the latest `keep` stay, in whole samples.
    pub fn bound(&mut self, limit: usize, keep: usize) {
        if self.queue.len() > limit {
            self.queue.drain(..(self.queue.len() - keep) & !1);
        }
    }
}

static PEAK: AtomicU32 = AtomicU32::new(0); // the loudest sample since `take_level`

/// Takes PCM from the phone into the level.
fn heard(pcm: &[u8]) {
    if state::get().window_visible {
        PEAK.fetch_max(peak(pcm), Ordering::Relaxed);
    }
}

fn peak(pcm: &[u8]) -> u32 {
    let (samples, _) = pcm.as_chunks::<2>();
    samples.iter().map(|&s| i16::from_le_bytes(s).unsigned_abs() as u32).max().unwrap_or(0)
}

/// The mic's level since the last call, from 0 (-60 dB or less) to 1 (full scale).
pub fn take_level() -> f32 {
    level(PEAK.swap(0, Ordering::Relaxed))
}

fn level(peak: u32) -> f32 {
    (1.0 + 20.0 * (peak as f32 / 32768.0).log10() / 60.0).clamp(0.0, 1.0)
}

/// Listens to the phone for the window's meter only, until an app records, the meter is gone or the
/// phone closes the connection. True if any audio arrived.
fn listen(mut phone: &TcpStream) -> bool {
    let _ = phone.set_read_timeout(Some(Duration::from_secs(5)));
    let mut chunk = [0; 4096];
    let mut received = false;
    while wanted(&state::get()) && !mic_wanted() {
        match phone.read(&mut chunk) {
            Ok(n) if n > 0 => heard(&chunk[..n]),
            _ => break,
        }
        received = true;
    }
    received
}

/// From the OS's mic watcher: whether any app records from the mic now. `recorders` names them,
/// for the log.
pub fn mic_use_changed(in_use: bool, recorders: impl FnOnce() -> String) {
    let was = state::update(|s| std::mem::replace(&mut s.mic_in_use, in_use));
    if in_use && !was {
        log!("mic opened by {}", recorders());
    }
    if !in_use && was {
        log!("mic closed by all applications");
    }
}

pub fn worker() {
    let mut mic = Mic::new();
    let mut failures = 0;
    loop {
        let error = mic.ready().err().unwrap_or_default();
        let ready = error.is_empty();
        state::update(|s| s.mic_error = error);
        if !ready || !wanted(&state::get()) {
            AUDIO_WAKE.wait(None);
            continue;
        }
        // connect first, so the phone starts recording while the mic is set up
        let received = phone::connect(phone::AUDIO_PORT).is_some_and(|phone| {
            let listened = listen(&phone);
            let started = || {
                log!("mic streaming");
                state::update(|s| s.mic_streaming = true);
            };
            let played = mic_wanted() && mic.play(phone, &AUDIO_WAKE, started);
            listened || played
        });
        if received {
            state::update(|s| s.mic_streaming = false);
            failures = 0;
        } else if wanted(&state::get()) {
            failures += 1;
            if failures == 1 {
                log!("mic: no audio from the phone, retrying");
            }
            AUDIO_WAKE.wait(Some(state::backoff(failures)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(peak(&[0, 0, 0x00, 0x80, 0xFF, 0x7F, 1]), 32768);
        assert_eq!((level(0), level(32768)), (0.0, 1.0));
        assert!((level(1036) - 0.5).abs() < 0.01); // -30 dB
    }
}
