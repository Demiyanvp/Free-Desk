//! Free-Desk Mobile — JNI-мост между Android-приложением и ядром Free-Desk.
//!
//! Строки передаются как массивы байтов UTF-8 (это надёжнее, чем JNI-строки
//! в разных версиях окружения), кадры экрана — как один массив байтов:
//! `[u64 seq][u16 ширина][u16 высота][u16 курсор X][u16 курсор Y][u8 форма][JPEG…]`.

mod files;

use freodesk_core::client::{self, ServerAddr, Target};
use freodesk_core::protocol::Message;
use jni::objects::{JByteArray, JClass, JObject};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring};
use jni::JNIEnv;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc;

struct FrameSlot {
    seq: u64,
    taken: u64,
    data: Vec<u8>,
}

impl Default for FrameSlot {
    fn default() -> Self {
        Self {
            seq: 0,
            taken: 0,
            data: Vec::new(),
        }
    }
}

/// Сколько звука держим в буфере, байт (примерно 120 мс стерео 48 кГц):
/// лучше потерять кусок, чем отставать от картинки.
const AUDIO_LIMIT: usize = 24_000;

/// Буфер принятого звука: куски (частота, каналы, 16-битные отсчёты).
#[derive(Default)]
struct AudioSlot {
    chunks: VecDeque<(u16, u8, Vec<u8>)>,
    bytes: usize,
}

impl AudioSlot {
    fn push(&mut self, sample_rate: u16, channels: u8, pcm: Vec<u8>) {
        self.bytes += pcm.len();
        self.chunks.push_back((sample_rate, channels, pcm));
        while self.bytes > AUDIO_LIMIT {
            match self.chunks.pop_front() {
                Some((_, _, old)) => self.bytes -= old.len(),
                None => break,
            }
        }
    }

    fn take(&mut self) -> Option<(u16, u8, Vec<u8>)> {
        let item = self.chunks.pop_front();
        if let Some((_, _, ref pcm)) = item {
            self.bytes -= pcm.len();
        }
        item
    }
}

struct Session {
    input: mpsc::Sender<Message>,
    latest: Arc<Mutex<FrameSlot>>,
    kill: Arc<AtomicBool>,
    /// Хост разрешил ввод с телефона (переключатель на плашке сессии).
    input_allowed: Arc<AtomicBool>,
    /// Управление сейчас у владельца ПК (перехват или блокировка).
    owner_local: Arc<AtomicBool>,
    /// Принятый звук с компьютера.
    audio: Arc<Mutex<AudioSlot>>,
    /// Профиль прав, назначенный удалённым ПК (байт профиля и маска прав).
    permission_kind: Arc<AtomicU8>,
    permission_bits: Arc<AtomicU16>,
}

static SESSIONS: OnceLock<Mutex<HashMap<i64, Arc<Session>>>> = OnceLock::new();
static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static LAST_ERROR: OnceLock<Mutex<String>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<i64, Arc<Session>>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn error_slot() -> &'static Mutex<String> {
    LAST_ERROR.get_or_init(|| Mutex::new(String::new()))
}

fn set_error(text: impl Into<String>) {
    if let Ok(mut e) = error_slot().lock() {
        *e = text.into();
    }
}

fn byte_string(env: &mut JNIEnv, arr: &JByteArray) -> String {
    match env.convert_byte_array(arr) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).to_string(),
        Err(_) => String::new(),
    }
}

fn to_java_bytes(env: &mut JNIEnv, data: &[u8]) -> jbyteArray {
    match env.byte_array_from_slice(data) {
        Ok(arr) => JObject::from(arr).into_raw() as jbyteArray,
        Err(_) => std::ptr::null_mut(),
    }
}

fn session_of(handle: i64) -> Option<Arc<Session>> {
    sessions().lock().ok()?.get(&handle).cloned()
}

fn start(
    target: Target,
    server: Option<ServerAddr>,
    our_id: u32,
    name: String,
    pin: Option<String>,
    lan_port: u16,
) -> jlong {
    let handle = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::channel::<Message>(256);
    let latest = Arc::new(Mutex::new(FrameSlot::default()));
    let kill = Arc::new(AtomicBool::new(false));
    let input_allowed = Arc::new(AtomicBool::new(true));
    let owner_local = Arc::new(AtomicBool::new(false));
    let audio_slot = Arc::new(Mutex::new(AudioSlot::default()));
    // По умолчанию считаем, что разрешено всё: настоящий профиль придёт первым
    // сообщением сессии и заменит эту догадку.
    let permission_kind = Arc::new(AtomicU8::new(
        freodesk_core::permissions::ProfileKind::Full.to_u8(),
    ));
    let permission_bits = Arc::new(AtomicU16::new(
        freodesk_core::permissions::PermissionSet::all().bits(),
    ));

    let session = Arc::new(Session {
        input: tx,
        latest: latest.clone(),
        kill: kill.clone(),
        input_allowed: input_allowed.clone(),
        owner_local: owner_local.clone(),
        audio: audio_slot.clone(),
        permission_kind: permission_kind.clone(),
        permission_bits: permission_bits.clone(),
    });
    if let Ok(mut map) = sessions().lock() {
        map.insert(handle, session);
    }
    set_error("");

    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                set_error(format!("Не удалось запустить сетевой движок: {e}"));
                if let Ok(mut map) = sessions().lock() {
                    map.remove(&handle);
                }
                return;
            }
        };
        runtime.block_on(async move {
            let opened =
                client::connect(&target, &server, our_id, name, pin, lan_port, &|_s| {}, None).await;
            let hs = match opened {
                Ok(h) => h,
                Err(e) => {
                    set_error(e);
                    if let Ok(mut map) = sessions().lock() {
                        map.remove(&handle);
                    }
                    return;
                }
            };
            let (writer, mut reader) = hs.channel.split();
            let writer = Arc::new(tokio::sync::Mutex::new(writer));

            // Отправка ввода из интерфейса.
            let writer_in = writer.clone();
            let kill_in = kill.clone();
            tokio::spawn(async move {
                while let Some(msg) = rx.recv().await {
                    if kill_in.load(Ordering::SeqCst) {
                        break;
                    }
                    if writer_in.lock().await.send(&msg).await.is_err() {
                        break;
                    }
                }
            });

            // Приём кадров экрана.
            loop {
                if kill.load(Ordering::SeqCst) {
                    let _ = writer
                        .lock()
                        .await
                        .send(&Message::Disconnect { reason: 0 })
                        .await;
                    break;
                }
                match reader.recv().await {
                    Ok(Message::VideoFrame {
                        seq,
                        width,
                        height,
                        cursor_x,
                        cursor_y,
                        cursor_shape,
                        jpeg,
                    }) => {
                        let mut packet = Vec::with_capacity(17 + jpeg.len());
                        packet.extend_from_slice(&seq.to_le_bytes());
                        packet.extend_from_slice(&width.to_le_bytes());
                        packet.extend_from_slice(&height.to_le_bytes());
                        packet.extend_from_slice(&cursor_x.to_le_bytes());
                        packet.extend_from_slice(&cursor_y.to_le_bytes());
                        packet.push(cursor_shape);
                        packet.extend_from_slice(&jpeg);
                        if let Ok(mut slot) = latest.lock() {
                            slot.seq = seq;
                            slot.data = packet;
                        }
                    }
                    Ok(Message::Ping { ts }) => {
                        let _ = writer.lock().await.send(&Message::Pong { ts }).await;
                    }
                    Ok(Message::FileStart { id, name, size }) => {
                        files::begin(id, &name, size);
                    }
                    Ok(Message::FileChunk { id, data }) => {
                        files::write(id, &data);
                    }
                    Ok(Message::FileEnd { id }) => {
                        files::finish(id);
                    }
                    Ok(Message::FileCancel { id, .. }) => {
                        files::cancel(id);
                    }
                    Ok(Message::AudioFrame {
                        sample_rate,
                        channels,
                        pcm,
                        ..
                    }) => {
                        if let Ok(mut slot) = audio_slot.lock() {
                            slot.push(sample_rate, channels, pcm);
                        }
                    }
                    Ok(Message::Permissions { profile }) => {
                        permission_kind.store(profile.kind.to_u8(), Ordering::SeqCst);
                        permission_bits.store(profile.permissions.bits(), Ordering::SeqCst);
                        files::log(&format!(
                            "Права от компьютера: {} ({})",
                            profile.kind.title(),
                            profile.permissions.describe()
                        ));
                    }
                    Ok(Message::InputToggle { allowed }) => {
                        input_allowed.store(allowed, Ordering::SeqCst);
                    }
                    Ok(Message::ControlState {
                        owner_is_local,
                        input_allowed: allowed,
                    }) => {
                        input_allowed.store(allowed, Ordering::SeqCst);
                        owner_local.store(owner_is_local, Ordering::SeqCst);
                    }
                    Ok(Message::OwnerTakeover { .. }) => {
                        owner_local.store(true, Ordering::SeqCst);
                    }
                    Ok(Message::Disconnect { .. }) => {
                        set_error("Удалённый компьютер завершил сессию");
                        break;
                    }
                    Ok(_) => {}
                    Err(e) if e.is_ignorable() => continue,
                    Err(e) => {
                        set_error(format!("Соединение прервано: {e}"));
                        break;
                    }
                }
            }
            if let Ok(mut map) = sessions().lock() {
                map.remove(&handle);
            }
        });
    });

    handle
}

/// Права сессии: старшие 16 бит — код профиля, младшие — маска прав.
fn permissions_packed(handle: i64) -> jint {
    match session_of(handle) {
        Some(session) => {
            let kind = session.permission_kind.load(Ordering::SeqCst) as i32;
            let bits = session.permission_bits.load(Ordering::SeqCst) as i32;
            (kind << 16) | bits
        }
        None => -1,
    }
}

// ---------------------------------------------------------------------------
// JNI-функции
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_connectById<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    host_id: jint,
    server: JByteArray<'local>,
    signal_port: jint,
    relay_port: jint,
    our_id: jint,
    pin: JByteArray<'local>,
    name: JByteArray<'local>,
    lan_port: jint,
) -> jlong {
    let server_host = byte_string(&mut env, &server);
    if server_host.trim().is_empty() {
        set_error("Укажите адрес своего сервера сигналинга");
        return 0;
    }
    let pin = if pin.is_null() {
        None
    } else {
        let p = byte_string(&mut env, &pin);
        if p.trim().len() >= 4 {
            Some(p)
        } else {
            None
        }
    };
    let name = byte_string(&mut env, &name);
    let addr = ServerAddr::new(
        server_host,
        signal_port.max(1) as u16,
        relay_port.max(1) as u16,
    );
    start(
        Target::ById(host_id.max(0) as u32),
        Some(addr),
        our_id.max(0) as u32,
        name,
        pin,
        lan_port.max(1) as u16,
    )
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_connectLan<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    address: JByteArray<'local>,
    our_id: jint,
    pin: JByteArray<'local>,
    name: JByteArray<'local>,
    lan_port: jint,
) -> jlong {
    let addr = byte_string(&mut env, &address);
    if addr.trim().is_empty() {
        set_error("Укажите IP-адрес компьютера");
        return 0;
    }
    let pin = if pin.is_null() {
        None
    } else {
        let p = byte_string(&mut env, &pin);
        if p.trim().len() >= 4 {
            Some(p)
        } else {
            None
        }
    };
    let name = byte_string(&mut env, &name);
    start(
        Target::Lan(addr),
        None,
        our_id.max(0) as u32,
        name,
        pin,
        lan_port.max(1) as u16,
    )
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_recvFrame<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jbyteArray {
    let Some(session) = session_of(handle as i64) else {
        return std::ptr::null_mut();
    };
    let data = {
        let Ok(mut slot) = session.latest.lock() else {
            return std::ptr::null_mut();
        };
        if slot.seq > slot.taken && !slot.data.is_empty() {
            slot.taken = slot.seq;
            Some(slot.data.clone())
        } else {
            None
        }
    };
    match data {
        Some(d) => to_java_bytes(&mut env, &d),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_mouseMove(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    x: jint,
    y: jint,
) {
    if let Some(s) = session_of(handle as i64) {
        let _ = s.input.try_send(Message::MouseMove {
            x: x.clamp(0, 65535) as u16,
            y: y.clamp(0, 65535) as u16,
        });
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_mouseButton(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    button: jint,
    down: jboolean,
) {
    if let Some(s) = session_of(handle as i64) {
        let _ = s.input.try_send(Message::MouseButton {
            button: button.clamp(0, 2) as u8,
            down: down != 0,
        });
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_wheel(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    delta: jint,
) {
    if let Some(s) = session_of(handle as i64) {
        let _ = s.input.try_send(Message::MouseWheel {
            delta: delta.clamp(-20, 20) as i16,
        });
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_keyEvent(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    vk: jint,
    down: jboolean,
    unicode: jint,
) {
    if let Some(s) = session_of(handle as i64) {
        let ch = if unicode > 0 {
            char::from_u32(unicode as u32)
        } else {
            None
        };
        let _ = s.input.try_send(Message::KeyEvent {
            vk_code: vk.clamp(0, 65535) as u16,
            down: down != 0,
            unicode: ch,
        });
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_textInput<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    text: JByteArray<'local>,
) {
    let text = byte_string(&mut env, &text);
    if text.is_empty() {
        return;
    }
    if let Some(s) = session_of(handle as i64) {
        for ch in text.chars() {
            let _ = s.input.try_send(Message::KeyEvent {
                vk_code: 0,
                down: true,
                unicode: Some(ch),
            });
            let _ = s.input.try_send(Message::KeyEvent {
                vk_code: 0,
                down: false,
                unicode: Some(ch),
            });
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_setClipboard<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    text: JByteArray<'local>,
) {
    let text = byte_string(&mut env, &text);
    if let Some(s) = session_of(handle as i64) {
        let _ = s.input.try_send(Message::ClipboardText { text });
    }
}

/// Отправить служебную комбинацию (1 — Ctrl+Alt+Del).
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_specialKey(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    kind: jint,
) {
    if let Some(session) = session_of(handle as i64) {
        let _ = session.input.try_send(Message::SpecialKey {
            kind: kind.clamp(0, 255) as u8,
        });
    }
}

/// Отправить клавишу по физическому скан-коду.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_scanKey(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    scan_code: jint,
    flags: jint,
    down: jboolean,
) {
    if let Some(session) = session_of(handle as i64) {
        let _ = session.input.try_send(Message::ScanKey {
            scan_code: scan_code.clamp(0, 65535) as u16,
            flags: flags.clamp(0, 255) as u8,
            down: down != 0,
        });
    }
}

/// Права, назначенные удалённым компьютером: `(код профиля << 16) | маска`.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_permissions(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    permissions_packed(handle as i64)
}

/// Папка, в которую складывать принятые файлы (задаёт приложение).
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_setFilesDir(
    mut env: JNIEnv,
    _class: JClass,
    dir: JByteArray,
) {
    let path = byte_string(&mut env, &dir);
    if !path.is_empty() {
        files::set_dir(path);
    }
}

/// Очередное сообщение о файлах (или null).
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_pollFileEvent(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    match files::take_event() {
        Some(text) => match env.new_string(text) {
            Ok(value) => value.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
        None => std::ptr::null_mut(),
    }
}

/// Начать отправку файла на компьютер. Возвращает номер передачи.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_sendFileStart(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    name: JByteArray,
    size: jlong,
) -> jint {
    let name = byte_string(&mut env, &name);
    let session = match session_of(handle as i64) {
        Some(s) => s,
        None => return 0,
    };
    let id = files::next_id();
    let message = Message::FileStart {
        id,
        name,
        size: size.max(0) as u64,
    };
    if session.input.try_send(message).is_err() {
        return 0;
    }
    id as jint
}

/// Отправить кусок файла. Возвращает true, если кусок ушёл.
///
/// Ждать места в очереди долго нельзя: JNI-вызов держит поток приложения,
/// а на телефоне это заканчивалось подвисаниями интерфейса. Поэтому ждём
/// максимум [`CHUNK_WAIT`], а при переполнении канала отдаём `false` —
/// Java-сторона прекращает передачу и отменяет её.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_sendFileChunk(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    id: jint,
    data: JByteArray,
) -> jboolean {
    // Паника внутри JNI убивает всё приложение: превращаем её в «не отправлено».
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let session = match session_of(handle as i64) {
            Some(s) => s,
            None => return false,
        };
        let bytes = match env.convert_byte_array(&data) {
            Ok(value) => value,
            Err(_) => return false,
        };
        push_chunk(&session.input, Message::FileChunk { id: id as u32, data: bytes })
    }));
    match result {
        Ok(true) => 1,
        _ => 0,
    }
}

/// Сколько ждать места в очереди отправки, прежде чем сдаться.
const CHUNK_WAIT: std::time::Duration = std::time::Duration::from_millis(3000);

/// Положить сообщение в очередь с ограниченным ожиданием.
fn push_chunk(tx: &mpsc::Sender<Message>, msg: Message) -> bool {
    let deadline = std::time::Instant::now() + CHUNK_WAIT;
    let mut msg = msg;
    loop {
        match tx.try_send(msg) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
            Err(mpsc::error::TrySendError::Full(back)) => {
                if std::time::Instant::now() >= deadline {
                    return false;
                }
                msg = back;
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        }
    }
}

/// Завершить отправку файла.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_sendFileEnd(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    id: jint,
) {
    if let Some(session) = session_of(handle as i64) {
        let _ = session
            .input
            .try_send(Message::FileEnd { id: id as u32 });
    }
}

/// Отменить отправку файла.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_sendFileCancel(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    id: jint,
) {
    if let Some(session) = session_of(handle as i64) {
        let _ = session.input.try_send(Message::FileCancel {
            id: id as u32,
            reason: 0,
        });
    }
}

/// Забрать очередной кусок звука: [каналы][частота u16 LE][16-битные отсчёты].
/// `null` — новых кусков нет.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_readAudio<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jbyteArray {
    let session = match session_of(handle as i64) {
        Some(s) => s,
        None => return std::ptr::null_mut(),
    };
    let taken = match session.audio.lock() {
        Ok(mut slot) => slot.take(),
        Err(_) => None,
    };
    let (sample_rate, channels, pcm) = match taken {
        Some(item) => item,
        None => return std::ptr::null_mut(),
    };
    let mut payload = Vec::with_capacity(pcm.len() + 3);
    payload.push(channels);
    payload.extend_from_slice(&sample_rate.to_le_bytes());
    payload.extend_from_slice(&pcm);
    to_java_bytes(&mut env, &payload)
}

/// Включить или выключить приём звука с компьютера.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_setAudio(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    want: jboolean,
) {
    if let Some(s) = session_of(handle as i64) {
        let _ = s.input.try_send(Message::AudioRequest { want: want != 0 });
    }
}

/// Включить/выключить управление с телефона (режим просмотра).
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_setControl(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    want: jboolean,
) {
    if let Some(s) = session_of(handle as i64) {
        let _ = s.input.try_send(Message::ControlRequest { want: want != 0 });
    }
}

/// Разрешил ли хост управление прямо сейчас.
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_inputAllowed(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jboolean {
    match session_of(handle as i64) {
        Some(s) => {
            if s.input_allowed.load(Ordering::SeqCst) {
                1
            } else {
                0
            }
        }
        None => 0,
    }
}

/// Управляет ли сейчас владелец ПК (перехват или блокировка).
#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_ownerLocal(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jboolean {
    match session_of(handle as i64) {
        Some(s) => {
            if s.owner_local.load(Ordering::SeqCst) {
                1
            } else {
                0
            }
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_disconnect(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if let Some(s) = session_of(handle as i64) {
        s.kill.store(true, Ordering::SeqCst);
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_isConnected(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jboolean {
    match session_of(handle as i64) {
        Some(s) if !s.kill.load(Ordering::SeqCst) => 1,
        _ => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_ru_freodesk_mobile_Native_lastError<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jbyteArray {
    let text = error_slot()
        .lock()
        .map(|e| e.clone())
        .unwrap_or_default();
    to_java_bytes(&mut env, text.as_bytes())
}
