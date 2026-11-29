//! The phone's mic into the virtual mic, only while an app on the PC records from it.

use crate::os::mic::Mic;
use crate::state::{self, AUDIO_WAKE};
use crate::{log, phone};

/// The mic is wanted while the phone is connected, its mic is on and an app records from the PC's mic.
pub fn mic_wanted() -> bool {
    let s = state::get();
    s.connected && s.phone.mic_on && s.mic_in_use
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
        if !ready || !mic_wanted() {
            AUDIO_WAKE.wait(None);
            continue;
        }
        // connect first, so the phone starts recording while the mic is set up
        let received = phone::connect(phone::AUDIO_PORT).is_some_and(|phone| {
            mic.play(phone, &AUDIO_WAKE, || {
                log!("mic streaming");
                state::update(|s| s.mic_streaming = true);
            })
        });
        if received {
            state::update(|s| s.mic_streaming = false);
            failures = 0;
        } else {
            failures += 1;
            if failures == 1 {
                log!("mic: no audio from the phone, retrying");
            }
            AUDIO_WAKE.wait(Some(state::backoff(failures)));
        }
    }
}
