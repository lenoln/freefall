//! The microphone and the speaker of Live mode: WASAPI in shared mode on the
//! default devices, each on a thread of its own. Windows converts between the
//! device's format and Live's 24 kHz mono PCM16 itself (AUTOCONVERTPCM), and
//! the stream asks for the communications category, so a driver that has echo
//! cancellation uses it. Nothing is opened before `listen` or `play`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use freefall_client_core::backend::Audio;
use freefall_client_core::live::{Chunker, Playback, RATE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AudioCategory_Communications, AudioClientProperties, EDataFlow,
    IAudioCaptureClient, IAudioClient, IAudioClient2, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eCommunications, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::core::{HRESULT, Interface};

/// Both threads look at their device this often; the buffers hold far more.
const POLL: Duration = Duration::from_millis(10);
/// 200 ms, in 100 ns units.
const BUFFER: i64 = 2_000_000;
/// Opening waits for the driver, never for longer than this.
const OPEN_WAIT: Duration = Duration::from_secs(5);
const BYTES: usize = 2;
const E_ACCESSDENIED: HRESULT = HRESULT(0x8007_0005_u32 as i32);
/// ERROR_NOT_FOUND: there is no such device.
const NOT_FOUND: HRESULT = HRESULT(0x8007_0490_u32 as i32);

fn explain(what: &str, e: windows::core::Error) -> String {
    match e.code() {
        E_ACCESSDENIED => {
            format!("{what}: Windows does not let desktop apps use it (Settings > Privacy & security > Microphone)")
        }
        NOT_FOUND => format!("{what}: none is connected"),
        _ => format!("{what}: {e}"),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// COM on a device thread, let go of when the thread ends.
struct Com;

impl Com {
    fn new() -> windows::core::Result<Com> {
        // SAFETY: once per thread, undone by Drop.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().map(|()| Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful call in new().
        unsafe { CoUninitialize() };
    }
}

/// The default device, ready to start with Live's format.
fn open(flow: EDataFlow) -> windows::core::Result<IAudioClient> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * BYTES as u32,
        nBlockAlign: BYTES as u16,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: plain COM calls on a thread with COM initialized (Com).
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let client: IAudioClient = devices
            .GetDefaultAudioEndpoint(flow, eCommunications)?
            .Activate(CLSCTX_ALL, None)?;
        if let Ok(c) = client.cast::<IAudioClient2>() {
            // Only a wish: without it there is no echo cancellation.
            let _ = c.SetClientProperties(&AudioClientProperties {
                cbSize: size_of::<AudioClientProperties>() as u32,
                eCategory: AudioCategory_Communications,
                ..Default::default()
            });
        }
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            BUFFER,
            0,
            &format,
            None,
        )?;
        Ok(client)
    }
}

/// A device thread; dropping it closes the device before it returns.
struct Device {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Device {
    /// Run `work` on a thread of its own. Returns once it says that the device
    /// is open, or with its error.
    fn start(
        name: &'static str,
        work: impl FnOnce(&AtomicBool, &dyn Fn()) -> windows::core::Result<()> + Send + 'static,
        failed: Arc<Mutex<Option<String>>>,
    ) -> Result<Device, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = channel::<Result<(), String>>();
        let on = stop.clone();
        let thread = std::thread::Builder::new()
            .name(format!("freefall-{name}"))
            .spawn(move || {
                let ready = || {
                    let _ = ready_tx.send(Ok(()));
                };
                if let Err(e) = Com::new().and_then(|_com| work(&on, &ready)) {
                    let e = explain(name, e);
                    *lock(&failed) = Some(e.clone());
                    let _ = ready_tx.send(Err(e));
                }
            })
            .map_err(|e| format!("{name}: {e}"))?;
        let mut device = Device {
            stop,
            thread: Some(thread),
        };
        match ready_rx.recv_timeout(OPEN_WAIT) {
            Ok(Ok(())) => Ok(device),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                // A stuck driver: it closes when it answers, nobody waits for it.
                device.stop.store(true, Ordering::SeqCst);
                device.thread = None;
                Err(format!("{name}: it did not open"))
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn record(stop: &AtomicBool, ready: &dyn Fn(), heard: &Mutex<Chunker>) -> windows::core::Result<()> {
    let client = open(eCapture)?;
    // SAFETY: every packet is copied between its GetBuffer and ReleaseBuffer.
    unsafe {
        let packets: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        ready();
        while !stop.load(Ordering::SeqCst) {
            while packets.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                packets.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let n = frames as usize * BYTES;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    lock(heard).push(&vec![0; n]);
                } else {
                    lock(heard).push(std::slice::from_raw_parts(data, n));
                }
                packets.ReleaseBuffer(frames)?;
            }
            std::thread::sleep(POLL);
        }
        client.Stop()
    }
}

fn speak(stop: &AtomicBool, ready: &dyn Fn(), queue: &Mutex<Playback>) -> windows::core::Result<()> {
    let client = open(eRender)?;
    // SAFETY: each buffer is filled to the size asked for before it goes back.
    unsafe {
        let out: IAudioRenderClient = client.GetService()?;
        let size = client.GetBufferSize()?;
        client.Start()?;
        ready();
        while !stop.load(Ordering::SeqCst) {
            if lock(queue).take_flush() {
                // What Windows already holds goes too.
                client.Stop()?;
                client.Reset()?;
                client.Start()?;
            }
            let free = size - client.GetCurrentPadding()?;
            let pcm = lock(queue).take(free as usize * BYTES);
            let frames = (pcm.len() / BYTES) as u32;
            if frames > 0 {
                let to = out.GetBuffer(frames)?;
                std::ptr::copy_nonoverlapping(pcm.as_ptr(), to, pcm.len());
                out.ReleaseBuffer(frames, 0)?;
            }
            std::thread::sleep(POLL);
        }
        client.Stop()
    }
}

#[derive(Default)]
pub struct WinAudio {
    microphone: Option<Device>,
    speaker: Option<Device>,
    heard: Arc<Mutex<Chunker>>,
    queue: Arc<Mutex<Playback>>,
    /// Why a device thread ended by itself.
    no_microphone: Arc<Mutex<Option<String>>>,
    no_speaker: Arc<Mutex<Option<String>>>,
}

impl Audio for WinAudio {
    fn listen(&mut self) -> Result<(), String> {
        self.close();
        let heard = self.heard.clone();
        let work = move |stop: &AtomicBool, ready: &dyn Fn()| record(stop, ready, &heard);
        self.microphone = Some(Device::start("microphone", work, self.no_microphone.clone())?);
        Ok(())
    }

    fn heard(&mut self) -> Result<Vec<Vec<u8>>, String> {
        let gone = lock(&self.no_microphone).take();
        if let Some(e) = gone {
            // A headset was unplugged: go on with the microphone that is the
            // default now. Without one the first error says more.
            self.listen().map_err(|_| e)?;
        }
        Ok(lock(&self.heard).take())
    }

    fn play(&mut self, pcm: &[u8]) -> Result<(), String> {
        if let Some(e) = lock(&self.no_speaker).take() {
            return Err(e);
        }
        if self.speaker.is_none() {
            let queue = self.queue.clone();
            let work = move |stop: &AtomicBool, ready: &dyn Fn()| speak(stop, ready, &queue);
            self.speaker = Some(Device::start("speaker", work, self.no_speaker.clone())?);
        }
        lock(&self.queue).push(pcm);
        Ok(())
    }

    fn flush(&mut self) {
        lock(&self.queue).flush();
    }

    fn close(&mut self) {
        self.microphone = None;
        self.speaker = None;
        *lock(&self.heard) = Chunker::default();
        *lock(&self.queue) = Playback::default();
        lock(&self.no_microphone).take();
        lock(&self.no_speaker).take();
    }
}
