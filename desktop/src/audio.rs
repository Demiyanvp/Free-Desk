//! Звук: захват системного звука на Windows (WASAPI loopback) и воспроизведение.
//!
//! Захват и воспроизведение сделаны прямыми вызовами Win32/COM (ole32, winmm),
//! чтобы не тянуть лишние зависимости. Формат передачи — PCM 16 бит, каналы по очереди;
//! частоту дискретизации и число каналов сообщает хост вместе с каждым куском.
//! На других платформах модуль ничего не делает.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use tokio::sync::mpsc::Sender;

/// Кусок звука с компьютера.
#[derive(Clone)]
pub struct AudioChunk {
    pub sample_rate: u16,
    pub channels: u8,
    /// 16-битные отсчёты, каналы по очереди, младший байт первым.
    pub pcm: Vec<u8>,
}

/// Длительность одного куска звука.
pub const CHUNK_MS: u32 = 20;

/// Куда сообщать о состоянии захвата звука.
pub type AudioLog = Arc<dyn Fn(String) + Send + Sync>;

/// Начать захват звука в отдельном потоке; куски уходят в `send`.
pub fn start_capture(stop: Arc<AtomicBool>, send: Sender<AudioChunk>, log: AudioLog) {
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("freodesk-audio-capture".to_string())
            .spawn(move || platform::capture(stop, send, log));
    }
    #[cfg(not(windows))]
    {
        let _ = (stop, send, log);
    }
}

/// Воспроизведение звука, приходящего с удалённого компьютера.
pub struct Playback {
    tx: std::sync::mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
}

impl Playback {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel::<AudioChunk>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        #[cfg(windows)]
        {
            let _ = std::thread::Builder::new()
                .name("freodesk-audio-play".to_string())
                .spawn(move || platform::playback(stop_thread, rx));
        }
        #[cfg(not(windows))]
        {
            let _ = (stop_thread, rx);
        }
        Self { tx, stop }
    }

    pub fn push(&self, chunk: AudioChunk) {
        let _ = self.tx.send(chunk);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
mod platform {
    use super::{AudioChunk, CHUNK_MS};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Receiver;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::mpsc::Sender as TokioSender;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
    }

    const CLSID_MMDEVICE_ENUMERATOR: Guid = Guid {
        d1: 0xBCDE_0395,
        d2: 0xE52F,
        d3: 0x467C,
        d4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
    };
    const IID_IMMDEVICE_ENUMERATOR: Guid = Guid {
        d1: 0xA956_64D2,
        d2: 0x9614,
        d3: 0x4F35,
        d4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
    };
    const IID_IAUDIO_CLIENT: Guid = Guid {
        d1: 0x1CB9_AD4C,
        d2: 0xDBFA,
        d3: 0x4C32,
        d4: [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2],
    };
    const IID_IAUDIO_CAPTURE_CLIENT: Guid = Guid {
        d1: 0xC8AD_BD64,
        d2: 0xE71E,
        d3: 0x48A0,
        d4: [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17],
    };

    const CLSCTX_ALL: u32 = 0x17;
    const COINIT_MULTITHREADED: u32 = 0x0;
    const E_RENDER: u32 = 0;
    const E_CONSOLE: u32 = 0;
    const SHAREMODE_SHARED: u32 = 0;
    const STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
    const BUFFER_DURATION_100NS: i64 = 2_000_000; // 200 мс
    const FLAG_SILENT: u32 = 0x2;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WaveFormatEx {
        format_tag: u16,
        channels: u16,
        samples_per_sec: u32,
        avg_bytes_per_sec: u32,
        block_align: u16,
        bits_per_sample: u16,
        cb_size: u16,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            clsctx: u32,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(ptr: *const c_void);
    }

    type GetDefaultEndpointFn =
        unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32;
    type ActivateFn =
        unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> i32;
    type GetMixFormatFn = unsafe extern "system" fn(*mut c_void, *mut *mut WaveFormatEx) -> i32;
    type InitializeFn = unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        i64,
        i64,
        *const WaveFormatEx,
        *const Guid,
    ) -> i32;
    type SimpleCallFn = unsafe extern "system" fn(*mut c_void) -> i32;
    type GetServiceFn =
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
    type GetNextPacketSizeFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type GetBufferFn = unsafe extern "system" fn(
        *mut c_void,
        *mut *mut u8,
        *mut u32,
        *mut u32,
        *mut u64,
        *mut u64,
    ) -> i32;
    type ReleaseBufferFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;
    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

    unsafe fn vtable(obj: *mut c_void) -> *const *const c_void {
        *(obj as *mut *const *const c_void)
    }

    /// Взять метод интерфейса COM по номеру в таблице виртуальных функций.
    unsafe fn method<T: Copy>(obj: *mut c_void, index: usize) -> T {
        let table = vtable(obj);
        std::mem::transmute_copy(&*table.add(index))
    }

    unsafe fn release(obj: *mut c_void) {
        if obj.is_null() {
            return;
        }
        let f: ReleaseFn = method(obj, 2);
        f(obj);
    }

    /// Захват системного звука (то, что играет компьютер).
    pub fn capture(
        stop: Arc<AtomicBool>,
        send: TokioSender<AudioChunk>,
        log: super::AudioLog,
    ) {
        unsafe {
            let hr = CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED);
            // 0x80010106 (RPC_E_CHANGED_MODE) — COM уже инициализирован в другом режиме.
            let initialized = hr >= 0;
            let logger = log.as_ref();
            match capture_loop(&stop, &send, logger) {
                Ok(()) => logger("Захват звука остановлен".to_string()),
                Err(e) => logger(format!("Звук недоступен: {e}")),
            }
            if initialized {
                CoUninitialize();
            }
        }
    }

    unsafe fn capture_loop(
        stop: &AtomicBool,
        send: &TokioSender<AudioChunk>,
        log: &dyn Fn(String),
    ) -> Result<(), String> {
        let mut enumerator: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr < 0 || enumerator.is_null() {
            return Err(format!("нет доступа к устройствам вывода (0x{hr:08X})"));
        }

        let get_default: GetDefaultEndpointFn = method(enumerator, 4);
        let mut device: *mut c_void = std::ptr::null_mut();
        let hr = get_default(enumerator, E_RENDER, E_CONSOLE, &mut device);
        release(enumerator);
        if hr < 0 || device.is_null() {
            return Err(format!("не найдено устройство воспроизведения (0x{hr:08X})"));
        }

        let activate: ActivateFn = method(device, 3);
        let mut client: *mut c_void = std::ptr::null_mut();
        let hr = activate(
            device,
            &IID_IAUDIO_CLIENT,
            CLSCTX_ALL,
            std::ptr::null_mut(),
            &mut client,
        );
        release(device);
        if hr < 0 || client.is_null() {
            return Err(format!("звуковое устройство не открылось (0x{hr:08X})"));
        }

        let get_mix_format: GetMixFormatFn = method(client, 8);
        let mut format_ptr: *mut WaveFormatEx = std::ptr::null_mut();
        let hr = get_mix_format(client, &mut format_ptr);
        if hr < 0 || format_ptr.is_null() {
            release(client);
            return Err(format!("не удалось узнать формат звука (0x{hr:08X})"));
        }

        let format = *format_ptr;
        let mut is_float = format.format_tag == WAVE_FORMAT_IEEE_FLOAT;
        if format.format_tag == WAVE_FORMAT_EXTENSIBLE {
            // WAVEFORMATEXTENSIBLE: 18 байт обычного заголовка, затем Samples (2),
            // маска каналов (4) и GUID подформата (16) — начинается с 24-го байта.
            let base = format_ptr as *const u8;
            let sub = base.add(24) as *const Guid;
            is_float = (*sub).d1 == 3; // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        }
        let bits = format.bits_per_sample;
        if !(is_float && bits == 32) && bits != 16 {
            CoTaskMemFree(format_ptr as *const c_void);
            release(client);
            return Err(format!("неподдерживаемый формат звука: {bits} бит"));
        }

        let initialize: InitializeFn = method(client, 3);
        let hr = initialize(
            client,
            SHAREMODE_SHARED,
            STREAMFLAGS_LOOPBACK,
            BUFFER_DURATION_100NS,
            0,
            format_ptr,
            std::ptr::null(),
        );
        CoTaskMemFree(format_ptr as *const c_void);
        if hr < 0 {
            release(client);
            return Err(format!("не удалось включить захват звука (0x{hr:08X})"));
        }

        let get_service: GetServiceFn = method(client, 14);
        let mut capture_client: *mut c_void = std::ptr::null_mut();
        let hr = get_service(client, &IID_IAUDIO_CAPTURE_CLIENT, &mut capture_client);
        if hr < 0 || capture_client.is_null() {
            release(client);
            return Err(format!("не удалось получить поток звука (0x{hr:08X})"));
        }

        let start_capture: SimpleCallFn = method(client, 10);
        if start_capture(client) < 0 {
            release(capture_client);
            release(client);
            return Err("не удалось запустить захват звука".to_string());
        }

        let next_size: GetNextPacketSizeFn = method(capture_client, 5);
        let get_buffer: GetBufferFn = method(capture_client, 3);
        let release_buffer: ReleaseBufferFn = method(capture_client, 4);

        let mut told_first = false;
        let mut channels = format.channels as usize;
        let mut sample_rate = format.samples_per_sec;
        let block_align = format.block_align.max(1) as usize;

        while !stop.load(Ordering::SeqCst) {
            let mut packet: u32 = 0;
            if next_size(capture_client, &mut packet) < 0 {
                break;
            }
            let mut samples: Vec<i16> = Vec::new();
            while packet > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames: u32 = 0;
                let mut flags: u32 = 0;
                let hr = get_buffer(
                    capture_client,
                    &mut data,
                    &mut frames,
                    &mut flags,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if hr < 0 || frames == 0 {
                    break;
                }
                let silent = flags & FLAG_SILENT != 0 || data.is_null();
                let byte_len = frames as usize * block_align;
                if silent {
                    samples.resize(samples.len() + frames as usize * channels, 0);
                } else {
                    let src = std::slice::from_raw_parts(data, byte_len);
                    convert(src, is_float, &mut samples);
                }
                release_buffer(capture_client, frames);
                if next_size(capture_client, &mut packet) < 0 {
                    break;
                }
            }

            if !samples.is_empty() {
                if channels > 2 {
                    // Оставляем первые два канала: плеер на клиенте ждёт моно/стерео.
                    let frames = samples.len() / channels;
                    let mut stereo = Vec::with_capacity(frames * 2);
                    for frame in 0..frames {
                        stereo.push(samples[frame * channels]);
                        stereo.push(samples[frame * channels + 1]);
                    }
                    samples = stereo;
                    channels = 2;
                }
                if sample_rate == 0 || sample_rate > u16::MAX as u32 {
                    sample_rate = 48_000;
                }
                let mut pcm = Vec::with_capacity(samples.len() * 2);
                for sample in &samples {
                    pcm.extend_from_slice(&sample.to_le_bytes());
                }
                let chunk = AudioChunk {
                    sample_rate: sample_rate as u16,
                    channels: channels as u8,
                    pcm,
                };
                if !told_first {
                    told_first = true;
                    log("Захват звука с компьютера запущен".to_string());
                }
                match send.try_send(chunk) {
                    Ok(()) => {}
                    // Канал заполнен — кусок пропускаем, чтобы звук не отставал.
                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
                    Err(_) => {}
                }
            }
            std::thread::sleep(Duration::from_millis(CHUNK_MS as u64 / 2));
        }

        let stop_capture: SimpleCallFn = method(client, 11);
        stop_capture(client);
        release(capture_client);
        release(client);
        Ok(())
    }

    fn convert(src: &[u8], is_float: bool, out: &mut Vec<i16>) {
        if is_float {
            for part in src.chunks_exact(4) {
                let value = f32::from_le_bytes([part[0], part[1], part[2], part[3]]);
                let scaled = (value.clamp(-1.0, 1.0) * 32_767.0) as i16;
                out.push(scaled);
            }
        } else {
            for part in src.chunks_exact(2) {
                out.push(i16::from_le_bytes([part[0], part[1]]));
            }
        }
    }

    // ------------------------------------------------------------------
    // Воспроизведение через winmm (waveOut) — простое и без зависимостей
    // ------------------------------------------------------------------

    const WHDR_DONE: u32 = 0x0000_0001;
    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WAVE_FORMAT_PCM: u16 = 1;
    /// Небольшой запас буферов сглаживает рывки сети (~160 мс).
    const MAX_PENDING: usize = 8;

    #[repr(C)]
    struct WaveHdr {
        data: *mut u8,
        buffer_length: u32,
        bytes_recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut c_void,
        reserved: usize,
    }

    #[link(name = "winmm")]
    extern "system" {
        fn waveOutOpen(
            handle: *mut *mut c_void,
            device: u32,
            format: *const WaveFormatEx,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        fn waveOutPrepareHeader(handle: *mut c_void, header: *mut WaveHdr, size: u32) -> u32;
        fn waveOutUnprepareHeader(handle: *mut c_void, header: *mut WaveHdr, size: u32) -> u32;
        fn waveOutWrite(handle: *mut c_void, header: *mut WaveHdr, size: u32) -> u32;
        fn waveOutReset(handle: *mut c_void) -> u32;
        fn waveOutClose(handle: *mut c_void) -> u32;
    }

    pub fn playback(stop: Arc<AtomicBool>, rx: Receiver<AudioChunk>) {
        unsafe {
            let mut handle: *mut c_void = std::ptr::null_mut();
            let mut rate: u32 = 0;
            let mut channels: u16 = 0;
            let mut pending: Vec<(Box<WaveHdr>, Box<Vec<u8>>)> = Vec::new();
            let header_size = std::mem::size_of::<WaveHdr>() as u32;

            while !stop.load(Ordering::SeqCst) {
                let mut index = 0;
                while index < pending.len() {
                    if pending[index].0.flags & WHDR_DONE != 0 {
                        let (mut header, _buffer) = pending.remove(index);
                        waveOutUnprepareHeader(handle, &mut *header, header_size);
                    } else {
                        index += 1;
                    }
                }

                let chunk = match rx.recv_timeout(Duration::from_millis(15)) {
                    Ok(chunk) => chunk,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if chunk.pcm.is_empty() || chunk.channels == 0 {
                    continue;
                }

                if handle.is_null()
                    || chunk.sample_rate as u32 != rate
                    || chunk.channels as u16 != channels
                {
                    if !handle.is_null() {
                        waveOutReset(handle);
                        waveOutClose(handle);
                        handle = std::ptr::null_mut();
                    }
                    pending.clear();
                    rate = chunk.sample_rate as u32;
                    channels = chunk.channels as u16;
                    let format = WaveFormatEx {
                        format_tag: WAVE_FORMAT_PCM,
                        channels,
                        samples_per_sec: rate,
                        avg_bytes_per_sec: rate * channels as u32 * 2,
                        block_align: channels * 2,
                        bits_per_sample: 16,
                        cb_size: 0,
                    };
                    let opened = waveOutOpen(
                        &mut handle,
                        WAVE_MAPPER,
                        &format,
                        0,
                        0,
                        0,
                    );
                    if opened != 0 {
                        handle = std::ptr::null_mut();
                        continue;
                    }
                }

                if handle.is_null() || pending.len() >= MAX_PENDING {
                    continue;
                }

                let mut buffer = Box::new(chunk.pcm);
                let header = Box::new(WaveHdr {
                    data: buffer.as_mut_ptr(),
                    buffer_length: buffer.len() as u32,
                    bytes_recorded: 0,
                    user: 0,
                    flags: 0,
                    loops: 0,
                    next: std::ptr::null_mut(),
                    reserved: 0,
                });
                let mut header = header;
                if waveOutPrepareHeader(handle, &mut *header, header_size) == 0 {
                    if waveOutWrite(handle, &mut *header, header_size) == 0 {
                        pending.push((header, buffer));
                    } else {
                        waveOutUnprepareHeader(handle, &mut *header, header_size);
                    }
                }
            }

            if !handle.is_null() {
                waveOutReset(handle);
                pending.clear();
                waveOutClose(handle);
            }
        }
    }
}
