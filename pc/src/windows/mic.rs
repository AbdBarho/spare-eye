//! Windows: the mic is VB-Cable. SpareEye plays the phone's audio into its playback end ("CABLE
//! Input") through WASAPI; apps record from its recording end, which is named after the phone.

use std::io::{ErrorKind, Read};
use std::net::TcpStream;
use std::os::windows::io::AsRawSocket;
use std::path::Path;
use std::sync::Mutex;

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName, PKEY_DeviceInterface_FriendlyName,
};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, HANDLE, PROPERTYKEY};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AudioSessionDisconnectReason,
    AudioSessionState, AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow,
    ERole, IAudioClient, IAudioRenderClient, IAudioSessionControl, IAudioSessionControl2, IAudioSessionEvents,
    IAudioSessionEvents_Impl, IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl,
    IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eRender,
};
use windows::Win32::Networking::WinSock::{
    FD_CLOSE, FD_READ, SOCKET, WSACloseEvent, WSACreateEvent, WSAEventSelect, WSAResetEvent,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantChangeType};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ, STGM_READWRITE};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, WaitForMultipleObjects,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::core::{BOOL, Error, GUID, IUnknownImpl, Interface, PCWSTR, PWSTR, Ref, Result, implement};

use super::{Wake, init_com};
use crate::phone::AUDIO_RATE;
use crate::state::AUDIO_WAKE;
use crate::{audio, log};

const AUDIO_BUFFER_MS: usize = 20;
const CABLE_INPUT: &str = "CABLE Input"; // VB-Cable's playback endpoint
const CABLE_ADAPTER: &str = "VB-Audio Virtual Cable"; // its adapter; kept when endpoints are renamed

fn device_string(device: &IMMDevice, key: &PROPERTYKEY) -> String {
    let value = unsafe { device.OpenPropertyStore(STGM_READ).and_then(|props| props.GetValue(key)) };
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// The first active endpoint whose `key` property contains `text`.
fn find_endpoint(flow: EDataFlow, key: &PROPERTYKEY, text: &str) -> Option<IMMDevice> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let list = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE).ok()?;
        let devices = (0..list.GetCount().ok()?).filter_map(|i| list.Item(i).ok());
        devices.into_iter().find(|device| device_string(device, key).contains(text))
    }
}

/// VB-Cable's recording endpoint, the PC's mic (found by its adapter, so renaming it is fine).
fn find_mic_endpoint() -> Option<IMMDevice> {
    find_endpoint(eCapture, &PKEY_DeviceInterface_FriendlyName, CABLE_ADAPTER)
}

/// The mic endpoint's own name, the part before " (VB-Audio Virtual Cable)", or "". COM must be initialised.
pub fn read_name() -> String {
    find_mic_endpoint().map(|device| device_string(&device, &PKEY_Device_DeviceDesc)).unwrap_or_default()
}

pub fn write_name(name: &str) -> bool {
    let write = || unsafe {
        let props = find_mic_endpoint()?.OpenPropertyStore(STGM_READWRITE).ok()?;
        props.SetValue(&PKEY_Device_DeviceDesc, &lpwstr(name).ok()?).and_then(|()| props.Commit()).ok()
    };
    write().is_some()
}

/// `text` as the kind of string that device names are stored as (VT_LPWSTR).
fn lpwstr(text: &str) -> Result<PROPVARIANT> {
    let mut value = PROPVARIANT::default();
    unsafe { PropVariantChangeType(&mut value, &PROPVARIANT::from(text), Default::default(), VT_LPWSTR)? };
    Ok(value)
}

// ------------------------------------------------------------------ who records from the mic

/// Wakes the audio worker when audio devices come or go (e.g. VB-Cable being installed).
#[implement(IMMNotificationClient)]
struct DeviceWatcher;

impl IMMNotificationClient_Impl for DeviceWatcher_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        AUDIO_WAKE.set();
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        AUDIO_WAKE.set();
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        AUDIO_WAKE.set();
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// The recording sessions on the mic endpoint. Their callbacks arrive on Windows' own threads.
struct Sessions(Vec<IAudioSessionControl>);
unsafe impl Send for Sessions {} // free-threaded COM objects

static SESSIONS: Mutex<Sessions> = Mutex::new(Sessions(Vec::new()));

fn is_active(session: &IAudioSessionControl) -> bool {
    unsafe { session.GetState() }.is_ok_and(|state| state == AudioSessionStateActive)
}

fn process_name(session: &IAudioSessionControl) -> String {
    let Ok(pid) = session.cast::<IAudioSessionControl2>().and_then(|s| unsafe { s.GetProcessId() }) else {
        return "unknown".into();
    };
    let mut path = [0u16; 260];
    let mut len = path.len() as u32;
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return format!("pid {pid}");
        };
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        if found.is_err() {
            return format!("pid {pid}");
        }
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Tells the audio worker whether any app records now.
fn sessions_changed() {
    let active = |sessions: &Sessions| sessions.0.iter().filter(|s| is_active(s)).map(process_name).collect::<Vec<_>>();
    let any = SESSIONS.lock().unwrap().0.iter().any(is_active);
    audio::mic_use_changed(any, || active(&SESSIONS.lock().unwrap()).join(", "));
}

/// Windows reports each app recording from the mic as an audio session on its endpoint, with a state
/// change when the app starts or stops recording. The phone's mic runs only while a session is active.
#[implement(IAudioSessionNotification, IAudioSessionEvents)]
struct SessionWatcher;

fn watch(session: &IAudioSessionControl, events: &IAudioSessionEvents) {
    let _ = unsafe { session.RegisterAudioSessionNotification(events) };
    SESSIONS.lock().unwrap().0.push(session.clone());
}

impl IAudioSessionNotification_Impl for SessionWatcher_Impl {
    fn OnSessionCreated(&self, session: Ref<IAudioSessionControl>) -> Result<()> {
        if let Some(session) = session.as_ref() {
            watch(session, &self.to_interface());
            sessions_changed();
        }
        Ok(())
    }
}

impl IAudioSessionEvents_Impl for SessionWatcher_Impl {
    fn OnStateChanged(&self, _: AudioSessionState) -> Result<()> {
        sessions_changed();
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        sessions_changed();
        Ok(())
    }
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
}

// ------------------------------------------------------------------ the mic

/// The microphone that apps on this PC see, fed with the phone's PCM (s16le, mono, AUDIO_RATE).
/// Created and used on the audio thread only.
pub struct Mic {
    _devices: Option<(IMMDeviceEnumerator, IMMNotificationClient)>, // keeps the device watcher registered
    watcher: IAudioSessionEvents,
    manager: Option<IAudioSessionManager2>, // set once the mic endpoint is being watched
}

impl Mic {
    pub fn new() -> Mic {
        init_com();
        let watch_devices = || unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let watcher: IMMNotificationClient = DeviceWatcher.into();
            enumerator.RegisterEndpointNotificationCallback(&watcher).ok()?;
            Some((enumerator, watcher))
        };
        Mic { _devices: watch_devices(), watcher: SessionWatcher.into(), manager: None }
    }

    /// Ok when the mic exists, else an error for the tray. Once the mic exists, every change in
    /// whether any app records from it goes to audio::mic_use_changed.
    pub fn ready(&mut self) -> std::result::Result<(), String> {
        self.prune();
        if self.manager.is_none() {
            self.manager = Some(self.start_watching().ok_or("VB-Cable not installed")?);
            sessions_changed();
        }
        Ok(())
    }

    fn start_watching(&self) -> Option<IAudioSessionManager2> {
        unsafe {
            let manager: IAudioSessionManager2 = find_mic_endpoint()?.Activate(CLSCTX_ALL, None).ok()?;
            let _ = manager.RegisterSessionNotification(&self.watcher.cast::<IAudioSessionNotification>().ok()?);
            // listing the sessions is also required before session notifications are delivered
            if let Ok(list) = manager.GetSessionEnumerator() {
                for session in (0..list.GetCount().unwrap_or(0)).filter_map(|i| list.GetSession(i).ok()) {
                    watch(&session, &self.watcher);
                }
            }
            Some(manager)
        }
    }

    /// Drops sessions of apps that have closed. Not allowed inside a session callback, so the audio
    /// thread does it.
    fn prune(&self) {
        let live =
            |s: &IAudioSessionControl| unsafe { s.GetState() }.is_ok_and(|state| state != AudioSessionStateExpired);
        let mut sessions = SESSIONS.lock().unwrap();
        let (live, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut sessions.0).into_iter().partition(live);
        sessions.0 = live;
        drop(sessions);
        for session in gone {
            let _ = unsafe { session.UnregisterAudioSessionNotification(&self.watcher) };
        }
    }

    /// Plays the phone's audio from `phone` into the mic, keeping the delay small (about 20 ms),
    /// until the phone closes the connection or the mic is no longer wanted. Calls `started` when
    /// audio first plays. True if any audio arrived.
    pub fn play(&self, phone: TcpStream, wake: &Wake, started: impl FnOnce()) -> bool {
        match unsafe { play(phone, wake, started) } {
            Ok(received) => received,
            Err(e) => {
                log!("ERROR: cannot play into CABLE Input ({e})");
                false
            }
        }
    }
}

/// One thread: it wakes for phone data, for the device and for state changes.
unsafe fn play(mut phone: TcpStream, wake: &Wake, started: impl FnOnce()) -> Result<bool> {
    unsafe {
        let device = find_endpoint(eRender, &PKEY_Device_FriendlyName, CABLE_INPUT)
            .ok_or_else(|| Error::new(E_FAIL, "no such device"))?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: AUDIO_RATE,
            nAvgBytesPerSec: AUDIO_RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut period = 0;
        client.GetDevicePeriod(Some(&mut period), None)?;
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, period, 0, &format, None)?;
        let buffer_frames = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;
        let device_event = CreateEventW(None, false, false, None)?;
        let socket_event = WSACreateEvent()?;
        // also makes the socket non-blocking
        WSAEventSelect(SOCKET(phone.as_raw_socket() as usize), Some(socket_event), (FD_READ | FD_CLOSE) as i32);
        let period_frames = (period as u64 * AUDIO_RATE as u64 / 10_000_000) as u32;
        let target_bytes = AUDIO_RATE as usize * AUDIO_BUFFER_MS / 1000 * 2;

        let mut queue: Vec<u8> = Vec::new(); // received PCM not yet played (a few KB)
        let mut started = Some(started);
        let mut open = true;
        // a device that stops mid-stream ends the stream like the phone would
        let _: Result<()> = (|| {
            client.SetEventHandle(device_event)?;
            client.Start()?;
            while open && audio::mic_wanted() {
                WaitForMultipleObjects(&[HANDLE(socket_event.0 as _), device_event, wake.handle()], false, INFINITE);
                let _ = WSAResetEvent(socket_event);
                let mut chunk = [0u8; 4096];
                loop {
                    match phone.read(&mut chunk) {
                        Ok(0) => open = false,
                        Ok(n) => {
                            queue.extend_from_slice(&chunk[..n]);
                            continue;
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => open = false,
                    }
                    break;
                }

                if queue.len() > target_bytes * 3 {
                    // keep the delay bounded, dropping whole samples only
                    queue.drain(..(queue.len() - target_bytes) & !1);
                }
                let padding = client.GetCurrentPadding()?;
                let frames = (buffer_frames - padding).min(queue.len() as u32 / 2);
                if frames > 0 {
                    let bytes = frames as usize * 2;
                    std::slice::from_raw_parts_mut(render.GetBuffer(frames)?, bytes).copy_from_slice(&queue[..bytes]);
                    queue.drain(..bytes);
                    render.ReleaseBuffer(frames, 0)?;
                    if let Some(started) = started.take() {
                        started();
                    }
                } else if padding < period_frames {
                    // underrun: just enough silence to keep the device running
                    let fill = period_frames - padding;
                    if render.GetBuffer(fill).is_ok() {
                        let _ = render.ReleaseBuffer(fill, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32);
                    }
                }
            }
            Ok(())
        })();
        let _ = client.Stop();
        let _ = WSACloseEvent(socket_event);
        let _ = CloseHandle(device_event);
        Ok(started.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_are_lpwstr() {
        let value = lpwstr("Xperia X Compact Mic").unwrap();
        assert_eq!(unsafe { value.Anonymous.Anonymous.vt }, VT_LPWSTR);
        assert_eq!(value.to_string(), "Xperia X Compact Mic");
    }
}
