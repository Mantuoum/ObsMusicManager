//! WASAPI device enumeration and the shared-mode render thread.
//!
//! Adapted from SoundDeck's `audio/wasapi.rs` (MIT, same author), simplified to
//! one render endpoint. Every COM call runs on a thread that initialized COM
//! itself as a multithreaded apartment: device enumeration runs on a one-shot
//! worker thread, and each render thread owns its WASAPI objects for its whole
//! lifetime. The mixer thread never touches COM.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crossbeam_channel::Sender;
use windows::core::{HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_FALSE, S_OK, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, EDataFlow, IAudioClient, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::format::{parse_format, write_output};
use super::resample::DeviceResampler;
use super::ring::Ring;
use super::{AudioDevice, CHANNELS};

/// How long the render loop waits on the device event before re-checking the
/// stop flag. A live endpoint signals far more often than this.
const WAIT_SLICE_MS: u32 = 20;
/// Consecutive silent waits (≈ 2 s) after which a live endpoint is declared gone.
const MAX_WAIT_TIMEOUTS: u32 = 100;

/// Messages from a render thread to the mixer thread that supervises it.
#[derive(Debug)]
pub(crate) enum RenderMsg {
    /// The stream is running and the endpoint's friendly name is known.
    Started { name: String, generation: u64 },
    /// Opening or running the endpoint failed; the render thread is exiting.
    Failed { message: String, generation: u64 },
}

// ---------------------------------------------------------------------------
// Device enumeration
// ---------------------------------------------------------------------------

pub(crate) fn list_output_devices() -> Result<Vec<AudioDevice>, String> {
    enumerate(eRender)
}

pub(crate) fn list_capture_devices() -> Result<Vec<AudioDevice>, String> {
    enumerate(eCapture)
}

/// Enumerates active endpoints of one data flow on a dedicated COM thread.
fn enumerate(flow: EDataFlow) -> Result<Vec<AudioDevice>, String> {
    let handle = thread::Builder::new()
        .name("obsmm-devices".into())
        .spawn(move || unsafe {
            let _com = ComGuard::new()?;
            enumerate_inner(flow)
        })
        .map_err(|e| format!("Could not start audio device thread: {e}"))?;

    match handle.join() {
        Ok(result) => result,
        Err(_) => Err("Audio device enumeration panicked".into()),
    }
}

struct ComGuard {
    initialized: bool,
}

/// Only an `S_OK` from `CoInitializeEx` means *this* guard owns the COM
/// apartment and may call `CoUninitialize`. `S_FALSE` means the thread was
/// already initialized by someone else — uninitializing it would tear down COM
/// underneath that owner.
fn owns_initialization(result: HRESULT) -> bool {
    result == S_OK
}

impl ComGuard {
    fn new() -> Result<Self, String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if owns_initialization(hr) {
                Ok(Self { initialized: true })
            } else if hr == S_FALSE {
                // Already initialized on this thread: usable, but not ours to release.
                Ok(Self { initialized: false })
            } else {
                Err(format!("COM initialization failed: {}", hr.message()))
            }
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn err(e: windows::core::Error) -> String {
    e.message().to_string()
}

unsafe fn enumerate_inner(flow: EDataFlow) -> Result<Vec<AudioDevice>, String> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(
        &MMDeviceEnumerator,
        None::<&windows::core::IUnknown>,
        CLSCTX_ALL,
    )
    .map_err(err)?;
    let collection = enumerator
        .EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)
        .map_err(err)?;
    let count = collection.GetCount().map_err(err)?;

    let default_id = enumerator
        .GetDefaultAudioEndpoint(flow, eConsole)
        .ok()
        .and_then(|d| device_id(&d).ok());

    let mut devices = Vec::new();
    for index in 0..count {
        let device = match collection.Item(index) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let id = match device_id(&device) {
            Ok(id) => id,
            Err(_) => continue,
        };
        let name = device_name(&device).unwrap_or_else(|| format!("Audio device {}", index + 1));
        let is_default = default_id.as_deref() == Some(id.as_str());
        devices.push(AudioDevice {
            id,
            name,
            is_default,
        });
    }
    Ok(devices)
}

unsafe fn device_id(device: &IMMDevice) -> Result<String, String> {
    let raw = device.GetId().map_err(err)?;
    let id = raw.to_string().map_err(|e| e.to_string());
    CoTaskMemFree(Some(raw.0 as *const c_void));
    id
}

unsafe fn device_name(device: &IMMDevice) -> Option<String> {
    let store = device.OpenPropertyStore(STGM_READ).ok()?;
    let value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
    let raw = PropVariantToStringAlloc(&value).ok()?;
    let name = raw.to_string().ok();
    CoTaskMemFree(Some(raw.0 as *const c_void));
    name
}

// ---------------------------------------------------------------------------
// Render thread
// ---------------------------------------------------------------------------

/// Spawns a render thread for `device_id` (None = the current Windows default
/// output endpoint). The thread sends [`RenderMsg::Started`] once the stream
/// runs, or [`RenderMsg::Failed`] before exiting on any error. Setting `stop`
/// makes the thread stop the stream, release its objects and exit cleanly
/// without sending a message.
pub(crate) fn spawn_render(
    device_id: Option<String>,
    ring: Arc<Ring>,
    events: Sender<RenderMsg>,
    stop: Arc<AtomicBool>,
    generation: u64,
) -> Result<JoinHandle<()>, String> {
    thread::Builder::new()
        .name("obsmm-render".into())
        .spawn(move || {
            super::raise_thread_priority();
            if let Err(message) =
                render_loop(device_id.as_deref(), &ring, &events, &stop, generation)
            {
                let _ = events.send(RenderMsg::Failed {
                    message,
                    generation,
                });
            }
        })
        .map_err(|e| format!("Could not start the audio render thread: {e}"))
}

fn render_loop(
    device_id: Option<&str>,
    ring: &Ring,
    events: &Sender<RenderMsg>,
    stop: &AtomicBool,
    generation: u64,
) -> Result<(), String> {
    let _com = ComGuard::new()?;

    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(
            &MMDeviceEnumerator,
            None::<&windows::core::IUnknown>,
            CLSCTX_ALL,
        )
        .map_err(err)?;

        let device = match device_id {
            Some(id) => {
                let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
                enumerator
                    .GetDevice(PCWSTR(wide.as_ptr()))
                    .map_err(|e| format!("Device unavailable: {}", e.message()))?
            }
            None => enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("No default output device: {}", e.message()))?,
        };
        let name = device_name(&device).unwrap_or_else(|| "Output device".into());

        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("Could not open audio device: {}", e.message()))?;

        let mix_ptr = client.GetMixFormat().map_err(err)?;
        let format = match parse_format(mix_ptr) {
            Ok(format) => format,
            Err(message) => {
                CoTaskMemFree(Some(mix_ptr as *const c_void));
                return Err(message);
            }
        };

        let initialize = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            0,
            0,
            mix_ptr,
            None,
        );
        CoTaskMemFree(Some(mix_ptr as *const c_void));
        initialize.map_err(|e| format!("Could not initialize audio stream: {}", e.message()))?;

        let buffer_size = client
            .GetBufferSize()
            .map_err(|e| format!("Could not query audio buffer: {}", e.message()))?;
        let render: IAudioRenderClient = client
            .GetService()
            .map_err(|e| format!("Could not get render client: {}", e.message()))?;

        let event = EventHandle::create()?;
        // The stream is not running yet: on either failure the guard closes the
        // event and COM unwinds the client, and `Stop` releases a half-attached
        // stream so the endpoint is never left armed.
        if let Err(e) = client.SetEventHandle(event.handle()) {
            let _ = client.Stop();
            return Err(format!("Could not attach audio event: {}", e.message()));
        }
        if let Err(e) = client.Start() {
            let _ = client.Stop();
            return Err(format!("Could not start audio stream: {}", e.message()));
        }

        let _ = events.send(RenderMsg::Started { name, generation });

        let max_frames = buffer_size as usize;
        let mut stereo = vec![0.0f32; max_frames * CHANNELS];
        let mut resampler = DeviceResampler::new(format.rate);

        let mut result = Ok(());
        let mut timeouts = 0u32;
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }

            let wait = WaitForSingleObject(event.handle(), WAIT_SLICE_MS);
            if wait == WAIT_TIMEOUT {
                // A live device signals the event continuously. A run of silent
                // waits means the endpoint is gone, not slow.
                timeouts += 1;
                if timeouts > MAX_WAIT_TIMEOUTS {
                    result = Err("Audio device stopped responding".into());
                    break;
                }
                continue;
            }
            timeouts = 0;
            if wait != WAIT_OBJECT_0 {
                result = Err("Audio device stopped responding".into());
                break;
            }

            let padding = match client.GetCurrentPadding() {
                Ok(p) => p,
                Err(e) => {
                    result = Err(format!("Audio device error: {}", e.message()));
                    break;
                }
            };
            let frames = max_frames.saturating_sub(padding as usize);
            if frames == 0 {
                continue;
            }

            resampler.render(ring, &mut stereo, frames);

            let data = match render.GetBuffer(frames as u32) {
                Ok(data) => data,
                Err(e) => {
                    result = Err(format!("Could not get audio buffer: {}", e.message()));
                    break;
                }
            };
            write_output(&format, &stereo, frames, data);
            if let Err(e) = render.ReleaseBuffer(frames as u32, 0) {
                result = Err(format!("Could not release audio buffer: {}", e.message()));
                break;
            }
        }

        let _ = client.Stop();
        result
    }
}

/// Owns one `CreateEventW` handle for the lifetime of a render loop.
///
/// `HANDLE` is a plain pointer with no `Drop` of its own, so a guard is the
/// only way an early `?` between `CreateEventW` and the loop's tail cannot
/// leak it. `CloseHandle` must run after `client.Stop()`; declaration order
/// gives that (the guard is declared after the client and drops before it).
struct EventHandle(HANDLE);

impl EventHandle {
    fn create() -> Result<Self, String> {
        let raw = unsafe { CreateEventW(None, false, false, PCWSTR::null()) };
        raw.map(Self)
            .map_err(|e| format!("Could not create audio event: {}", e.message()))
    }

    fn handle(&self) -> HANDLE {
        self.0
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::GUID;

    #[test]
    fn only_an_s_ok_com_initialization_is_owned() {
        assert!(owns_initialization(S_OK));
        assert!(!owns_initialization(S_FALSE));
        assert!(!owns_initialization(HRESULT(-1)));
    }

    #[test]
    fn float_subformat_guid_constant_matches_ieee_float() {
        let guid = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);
        assert_eq!(guid.data1, 3);
    }
}
