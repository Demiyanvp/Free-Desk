//! Бинарный протокол Free-Desk.
//!
//! Формат кадра в TCP-потоке: `[u32 LE длина][u8 тип][тело]`.
//! Формат датаграммы в UDP: `[u8 тип][тело]` (один кадр на датаграмму).
//! Все числа — little-endian. Строки — `[u32 LE длина][байты UTF-8]`.

use thiserror::Error;

impl ProtocolError {
    /// Сообщение неизвестного типа: его можно просто пропустить,
    /// не разрывая соединение (нужно для совместимости версий).
    pub fn is_ignorable(&self) -> bool {
        matches!(self, ProtocolError::UnknownType(_))
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("неполный кадр: требуется {0} байт, доступно {1}")]
    Truncated(usize, usize),
    #[error("неизвестный тип сообщения: 0x{0:02x}")]
    UnknownType(u8),
    #[error("кадр превышает максимальный размер: {0}")]
    TooLarge(u32),
    #[error("строка не является корректным UTF-8")]
    InvalidUtf8,
    #[error("неверная длина поля")]
    InvalidLength,
}

pub const PROTOCOL_VERSION: u8 = 1;
pub const MAX_FRAME_SIZE: u32 = 16 * 1024 * 1024;

pub const MSG_CLIENT_HELLO: u8 = 0x01;
pub const MSG_HOST_HELLO: u8 = 0x02;
pub const MSG_CLIENT_AUTH: u8 = 0x03;
pub const MSG_HOST_AUTH_RESULT: u8 = 0x04;
pub const MSG_VIDEO_FRAME: u8 = 0x05;
pub const MSG_MOUSE_MOVE: u8 = 0x06;
pub const MSG_MOUSE_BUTTON: u8 = 0x07;
pub const MSG_MOUSE_WHEEL: u8 = 0x08;
pub const MSG_KEY_EVENT: u8 = 0x09;
pub const MSG_CLIPBOARD_TEXT: u8 = 0x0a;
pub const MSG_CONTROL_REQUEST: u8 = 0x0b;
pub const MSG_CONTROL_STATE: u8 = 0x0c;
pub const MSG_OWNER_TAKEOVER: u8 = 0x0d;
pub const MSG_DISCONNECT: u8 = 0x0e;
pub const MSG_PING: u8 = 0x0f;
pub const MSG_PONG: u8 = 0x10;
pub const MSG_SESSION_INFO: u8 = 0x11;
pub const MSG_INPUT_TOGGLE: u8 = 0x12;
pub const MSG_PUNCH: u8 = 0x13;
/// Звук с компьютера (PCM 16 бит, каналы чередуются).
pub const MSG_AUDIO_FRAME: u8 = 0x14;
/// Клиент просит присылать/не присылать звук.
pub const MSG_AUDIO_REQUEST: u8 = 0x15;
/// Начало передачи файла: идентификатор, имя, размер.
pub const MSG_FILE_START: u8 = 0x16;
/// Кусок файла.
pub const MSG_FILE_CHUNK: u8 = 0x17;
/// Передача файла завершена.
pub const MSG_FILE_END: u8 = 0x18;
/// Передача файла отменена.
pub const MSG_FILE_CANCEL: u8 = 0x19;
/// Служебная комбинация, которую нельзя нажать обычными клавишами.
pub const MSG_SPECIAL_KEY: u8 = 0x1a;
/// Клавиша по физическому скан-коду (как на настоящей клавиатуре).
pub const MSG_SCAN_KEY: u8 = 0x1b;
/// Профиль прав клиента в этой сессии.
pub const MSG_PERMISSIONS: u8 = 0x1c;
/// Задание печати: документ напечатан на управляемом ПК.
pub const MSG_PRINT_OFFER: u8 = 0x1d;
/// Итог печати у оператора.
pub const MSG_PRINT_RESULT: u8 = 0x1e;

/// Служебные комбинации для `SpecialKey.kind`.
pub mod special_key {
    /// Ctrl+Alt+Del (secure attention sequence).
    pub const CTRL_ALT_DEL: u8 = 1;
}

/// Дополнительные признаки `ScanKey.flags`.
pub mod scan_flags {
    /// Расширенная клавиша (стрелки, Insert/Delete, правый Ctrl/Alt, Win).
    pub const EXTENDED: u8 = 1;
}

/// Наибольший размер куска файла за одно сообщение.
pub const MAX_FILE_CHUNK: usize = 64 * 1024;

/// Режим авторизации на стороне хоста.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Подтверждение подключения в один клик на экране владельца.
    Approval,
    /// Постоянный PIN-код.
    Pin,
}

impl AuthMode {
    pub fn from_u8(v: u8) -> Self {
        if v == 1 {
            AuthMode::Pin
        } else {
            AuthMode::Approval
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            AuthMode::Approval => 0,
            AuthMode::Pin => 1,
        }
    }
}

/// Формы курсора, передаваемые вместе с кадром видео.
pub mod cursor_shape {
    pub const ARROW: u8 = 0;
    pub const IBEAM: u8 = 1;
    pub const HAND: u8 = 2;
    pub const SIZE_ALL: u8 = 3;
    pub const SIZE_NS: u8 = 4;
    pub const SIZE_WE: u8 = 5;
    pub const SIZE_NWSE: u8 = 6;
    pub const SIZE_NESW: u8 = 7;
    pub const CROSSHAIR: u8 = 8;
    pub const WAIT: u8 = 9;
    pub const HELP: u8 = 10;
    pub const NO: u8 = 11;
}

/// Кнопки мыши.
pub mod mouse_button {
    pub const LEFT: u8 = 0;
    pub const RIGHT: u8 = 1;
    pub const MIDDLE: u8 = 2;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    ClientHello {
        pubkey: [u8; 32],
        nonce: u64,
        client_id: u32,
    },
    HostHello {
        pubkey: [u8; 32],
        nonce: u64,
        host_id: u32,
        auth_mode: AuthMode,
        session_id: u64,
    },
    ClientAuth {
        pin_proof: [u8; 32],
        has_pin: bool,
        client_name: String,
        /// ОС клиента (`windows`, `android`, …); пусто — старая версия.
        client_os: String,
        /// Версия клиента; пусто — старая версия.
        client_version: String,
    },
    HostAuthResult {
        accepted: bool,
        reason: u8,
    },
    VideoFrame {
        seq: u64,
        width: u16,
        height: u16,
        cursor_x: u16,
        cursor_y: u16,
        cursor_shape: u8,
        jpeg: Vec<u8>,
    },
    MouseMove {
        x: u16,
        y: u16,
    },
    MouseButton {
        button: u8,
        down: bool,
    },
    MouseWheel {
        delta: i16,
    },
    KeyEvent {
        vk_code: u16,
        down: bool,
        unicode: Option<char>,
    },
    ClipboardText {
        text: String,
    },
    ControlRequest {
        want: bool,
    },
    ControlState {
        owner_is_local: bool,
        input_allowed: bool,
    },
    OwnerTakeover {
        at_ms: u64,
    },
    Disconnect {
        reason: u8,
    },
    Ping {
        ts: u64,
    },
    Pong {
        ts: u64,
    },
    SessionInfo {
        width: u32,
        height: u32,
        host_name: String,
    },
    InputToggle {
        allowed: bool,
    },
    Punch {
        session_id: u64,
        kind: u8,
    },
    /// Кусок звука с компьютера: 16-битные отсчёты, каналы по очереди.
    AudioFrame {
        seq: u32,
        sample_rate: u16,
        channels: u8,
        pcm: Vec<u8>,
    },
    /// Клиент включает или выключает приём звука.
    AudioRequest {
        want: bool,
    },
    /// Начало приёма файла.
    FileStart {
        id: u32,
        name: String,
        size: u64,
    },
    /// Кусок файла.
    FileChunk {
        id: u32,
        data: Vec<u8>,
    },
    /// Файл передан полностью.
    FileEnd {
        id: u32,
    },
    /// Передача отменена (код причины: 0 — отправитель передумал, 1 — ошибка чтения).
    FileCancel {
        id: u32,
        reason: u8,
    },
    /// Служебная комбинация (см. `special_key`).
    SpecialKey {
        kind: u8,
    },
    /// Задание печати: пакет байт приходит обычным файловым каналом с тем же `id`.
    PrintOffer {
        id: u32,
        name: String,
        size: u64,
    },
    /// Чем закончилась печать у оператора.
    PrintResult {
        id: u32,
        ok: bool,
        note: String,
    },
    /// Профиль прав, назначенный владельцем ПК.
    Permissions {
        profile: crate::permissions::PermissionProfile,
    },
    /// Клавиша по физическому скан-коду: агент применит свою раскладку.
    ScanKey {
        scan_code: u16,
        flags: u8,
        down: bool,
    },
}

/// Сериализатор в бинарный формат протокола.
#[derive(Debug, Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn u16_le(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32_le(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64_le(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i16_le(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub fn string(&mut self, s: &str) {
        self.u32_le(s.len() as u32);
        self.bytes(s.as_bytes());
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// Десериализатор с проверкой границ.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.remaining() < n {
            return Err(ProtocolError::Truncated(n, self.remaining()));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    pub fn u16_le(&mut self) -> Result<u16, ProtocolError> {
        let b: [u8; 2] = self
            .take(2)?
            .try_into()
            .map_err(|_| ProtocolError::InvalidLength)?;
        Ok(u16::from_le_bytes(b))
    }

    pub fn u32_le(&mut self) -> Result<u32, ProtocolError> {
        let b: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| ProtocolError::InvalidLength)?;
        Ok(u32::from_le_bytes(b))
    }

    pub fn u64_le(&mut self) -> Result<u64, ProtocolError> {
        let b: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| ProtocolError::InvalidLength)?;
        Ok(u64::from_le_bytes(b))
    }

    pub fn i16_le(&mut self) -> Result<i16, ProtocolError> {
        let b: [u8; 2] = self
            .take(2)?
            .try_into()
            .map_err(|_| ProtocolError::InvalidLength)?;
        Ok(i16::from_le_bytes(b))
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        self.take(n)
    }

    pub fn string(&mut self) -> Result<String, ProtocolError> {
        let len = self.u32_le()? as usize;
        let b = self.take(len)?;
        String::from_utf8(b.to_vec()).map_err(|_| ProtocolError::InvalidUtf8)
    }
}

/// Закодировать сообщение в тело кадра (тип + поля, без префикса длины).
pub fn encode(msg: &Message) -> Vec<u8> {
    let mut w = Writer::new();
    match msg {
        Message::ClientHello {
            pubkey,
            nonce,
            client_id,
        } => {
            w.u8(MSG_CLIENT_HELLO);
            w.u8(PROTOCOL_VERSION);
            w.bytes(pubkey);
            w.u64_le(*nonce);
            w.u32_le(*client_id);
        }
        Message::HostHello {
            pubkey,
            nonce,
            host_id,
            auth_mode,
            session_id,
        } => {
            w.u8(MSG_HOST_HELLO);
            w.u8(PROTOCOL_VERSION);
            w.bytes(pubkey);
            w.u64_le(*nonce);
            w.u32_le(*host_id);
            w.u8(auth_mode.as_u8());
            w.u64_le(*session_id);
        }
        Message::ClientAuth {
            pin_proof,
            has_pin,
            client_name,
            client_os,
            client_version,
        } => {
            w.u8(MSG_CLIENT_AUTH);
            w.bytes(pin_proof);
            w.u8(if *has_pin { 1 } else { 0 });
            w.string(client_name);
            // Поля добавлены в версии 0.4: старый хост просто не прочитает хвост.
            w.string(client_os);
            w.string(client_version);
        }
        Message::HostAuthResult { accepted, reason } => {
            w.u8(MSG_HOST_AUTH_RESULT);
            w.u8(if *accepted { 1 } else { 0 });
            w.u8(*reason);
        }
        Message::VideoFrame {
            seq,
            width,
            height,
            cursor_x,
            cursor_y,
            cursor_shape,
            jpeg,
        } => {
            w.u8(MSG_VIDEO_FRAME);
            w.u64_le(*seq);
            w.u16_le(*width);
            w.u16_le(*height);
            w.u16_le(*cursor_x);
            w.u16_le(*cursor_y);
            w.u8(*cursor_shape);
            w.u32_le(jpeg.len() as u32);
            w.bytes(jpeg);
        }
        Message::MouseMove { x, y } => {
            w.u8(MSG_MOUSE_MOVE);
            w.u16_le(*x);
            w.u16_le(*y);
        }
        Message::MouseButton { button, down } => {
            w.u8(MSG_MOUSE_BUTTON);
            w.u8(*button);
            w.u8(if *down { 1 } else { 0 });
        }
        Message::MouseWheel { delta } => {
            w.u8(MSG_MOUSE_WHEEL);
            w.i16_le(*delta);
        }
        Message::KeyEvent {
            vk_code,
            down,
            unicode,
        } => {
            w.u8(MSG_KEY_EVENT);
            w.u16_le(*vk_code);
            w.u8(if *down { 1 } else { 0 });
            match unicode {
                Some(c) => {
                    w.u8(1);
                    w.u32_le(*c as u32);
                }
                None => {
                    w.u8(0);
                    w.u32_le(0);
                }
            }
        }
        Message::ClipboardText { text } => {
            w.u8(MSG_CLIPBOARD_TEXT);
            w.string(text);
        }
        Message::ControlRequest { want } => {
            w.u8(MSG_CONTROL_REQUEST);
            w.u8(if *want { 1 } else { 0 });
        }
        Message::ControlState {
            owner_is_local,
            input_allowed,
        } => {
            w.u8(MSG_CONTROL_STATE);
            w.u8(if *owner_is_local { 1 } else { 0 });
            w.u8(if *input_allowed { 1 } else { 0 });
        }
        Message::OwnerTakeover { at_ms } => {
            w.u8(MSG_OWNER_TAKEOVER);
            w.u64_le(*at_ms);
        }
        Message::Disconnect { reason } => {
            w.u8(MSG_DISCONNECT);
            w.u8(*reason);
        }
        Message::Ping { ts } => {
            w.u8(MSG_PING);
            w.u64_le(*ts);
        }
        Message::Pong { ts } => {
            w.u8(MSG_PONG);
            w.u64_le(*ts);
        }
        Message::SessionInfo {
            width,
            height,
            host_name,
        } => {
            w.u8(MSG_SESSION_INFO);
            w.u32_le(*width);
            w.u32_le(*height);
            w.string(host_name);
        }
        Message::InputToggle { allowed } => {
            w.u8(MSG_INPUT_TOGGLE);
            w.u8(if *allowed { 1 } else { 0 });
        }
        Message::Punch { session_id, kind } => {
            w.u8(MSG_PUNCH);
            w.u64_le(*session_id);
            w.u8(*kind);
        }
        Message::AudioFrame {
            seq,
            sample_rate,
            channels,
            pcm,
        } => {
            w.u8(MSG_AUDIO_FRAME);
            w.u32_le(*seq);
            w.u16_le(*sample_rate);
            w.u8(*channels);
            w.u32_le(pcm.len() as u32);
            w.bytes(pcm);
        }
        Message::AudioRequest { want } => {
            w.u8(MSG_AUDIO_REQUEST);
            w.u8(if *want { 1 } else { 0 });
        }
        Message::FileStart { id, name, size } => {
            w.u8(MSG_FILE_START);
            w.u32_le(*id);
            w.u64_le(*size);
            w.string(name);
        }
        Message::FileChunk { id, data } => {
            w.u8(MSG_FILE_CHUNK);
            w.u32_le(*id);
            w.u32_le(data.len() as u32);
            w.bytes(data);
        }
        Message::FileEnd { id } => {
            w.u8(MSG_FILE_END);
            w.u32_le(*id);
        }
        Message::FileCancel { id, reason } => {
            w.u8(MSG_FILE_CANCEL);
            w.u32_le(*id);
            w.u8(*reason);
        }
        Message::SpecialKey { kind } => {
            w.u8(MSG_SPECIAL_KEY);
            w.u8(*kind);
        }
        Message::PrintOffer { id, name, size } => {
            w.u8(MSG_PRINT_OFFER);
            w.u32_le(*id);
            w.string(name);
            w.u64_le(*size);
        }
        Message::PrintResult { id, ok, note } => {
            w.u8(MSG_PRINT_RESULT);
            w.u32_le(*id);
            w.u8(if *ok { 1 } else { 0 });
            w.string(note);
        }
        Message::Permissions { profile } => {
            w.u8(MSG_PERMISSIONS);
            let bytes = profile.encode();
            w.u8(bytes[0]);
            w.u8(bytes[1]);
            w.u8(bytes[2]);
        }
        Message::ScanKey {
            scan_code,
            flags,
            down,
        } => {
            w.u8(MSG_SCAN_KEY);
            w.u16_le(*scan_code);
            w.u8(*flags);
            w.u8(if *down { 1 } else { 0 });
        }
    }
    w.finish()
}

/// Декодировать тело кадра в сообщение.
pub fn decode(body: &[u8]) -> Result<Message, ProtocolError> {
    let mut r = Reader::new(body);
    let t = r.u8()?;
    match t {
        MSG_CLIENT_HELLO => {
            let _version = r.u8()?;
            let mut pubkey = [0u8; 32];
            pubkey.copy_from_slice(r.bytes(32)?);
            let nonce = r.u64_le()?;
            let client_id = r.u32_le()?;
            Ok(Message::ClientHello {
                pubkey,
                nonce,
                client_id,
            })
        }
        MSG_HOST_HELLO => {
            let _version = r.u8()?;
            let mut pubkey = [0u8; 32];
            pubkey.copy_from_slice(r.bytes(32)?);
            let nonce = r.u64_le()?;
            let host_id = r.u32_le()?;
            let auth_mode = AuthMode::from_u8(r.u8()?);
            let session_id = r.u64_le()?;
            Ok(Message::HostHello {
                pubkey,
                nonce,
                host_id,
                auth_mode,
                session_id,
            })
        }
        MSG_CLIENT_AUTH => {
            let mut pin_proof = [0u8; 32];
            pin_proof.copy_from_slice(r.bytes(32)?);
            let has_pin = r.u8()? != 0;
            let client_name = r.string()?;
            Ok(Message::ClientAuth {
                pin_proof,
                has_pin,
                client_name,
                // Хвост может отсутствовать (старый клиент) — это не ошибка.
                client_os: r.string().unwrap_or_default(),
                client_version: r.string().unwrap_or_default(),
            })
        }
        MSG_HOST_AUTH_RESULT => {
            let accepted = r.u8()? != 0;
            let reason = r.u8()?;
            Ok(Message::HostAuthResult { accepted, reason })
        }
        MSG_VIDEO_FRAME => {
            let seq = r.u64_le()?;
            let width = r.u16_le()?;
            let height = r.u16_le()?;
            let cursor_x = r.u16_le()?;
            let cursor_y = r.u16_le()?;
            let cursor_shape = r.u8()?;
            let len = r.u32_le()? as usize;
            let jpeg = r.bytes(len)?.to_vec();
            Ok(Message::VideoFrame {
                seq,
                width,
                height,
                cursor_x,
                cursor_y,
                cursor_shape,
                jpeg,
            })
        }
        MSG_MOUSE_MOVE => Ok(Message::MouseMove {
            x: r.u16_le()?,
            y: r.u16_le()?,
        }),
        MSG_MOUSE_BUTTON => Ok(Message::MouseButton {
            button: r.u8()?,
            down: r.u8()? != 0,
        }),
        MSG_MOUSE_WHEEL => Ok(Message::MouseWheel {
            delta: r.i16_le()?,
        }),
        MSG_KEY_EVENT => {
            let vk_code = r.u16_le()?;
            let down = r.u8()? != 0;
            let has_unicode = r.u8()? != 0;
            let code = r.u32_le()?;
            let unicode = if has_unicode {
                char::from_u32(code)
            } else {
                None
            };
            Ok(Message::KeyEvent {
                vk_code,
                down,
                unicode,
            })
        }
        MSG_CLIPBOARD_TEXT => Ok(Message::ClipboardText {
            text: r.string()?,
        }),
        MSG_CONTROL_REQUEST => Ok(Message::ControlRequest {
            want: r.u8()? != 0,
        }),
        MSG_CONTROL_STATE => Ok(Message::ControlState {
            owner_is_local: r.u8()? != 0,
            input_allowed: r.u8()? != 0,
        }),
        MSG_OWNER_TAKEOVER => Ok(Message::OwnerTakeover {
            at_ms: r.u64_le()?,
        }),
        MSG_DISCONNECT => Ok(Message::Disconnect { reason: r.u8()? }),
        MSG_PING => Ok(Message::Ping { ts: r.u64_le()? }),
        MSG_PONG => Ok(Message::Pong { ts: r.u64_le()? }),
        MSG_SESSION_INFO => Ok(Message::SessionInfo {
            width: r.u32_le()?,
            height: r.u32_le()?,
            host_name: r.string()?,
        }),
        MSG_INPUT_TOGGLE => Ok(Message::InputToggle {
            allowed: r.u8()? != 0,
        }),
        MSG_PUNCH => Ok(Message::Punch {
            session_id: r.u64_le()?,
            kind: r.u8()?,
        }),
        MSG_AUDIO_FRAME => {
            let seq = r.u32_le()?;
            let sample_rate = r.u16_le()?;
            let channels = r.u8()?;
            let len = r.u32_le()? as usize;
            if len > MAX_FRAME_SIZE as usize {
                return Err(ProtocolError::TooLarge(len as u32));
            }
            let pcm = r.bytes(len)?.to_vec();
            Ok(Message::AudioFrame {
                seq,
                sample_rate,
                channels,
                pcm,
            })
        }
        MSG_AUDIO_REQUEST => Ok(Message::AudioRequest { want: r.u8()? != 0 }),
        MSG_FILE_START => {
            let id = r.u32_le()?;
            let size = r.u64_le()?;
            let name = r.string()?;
            Ok(Message::FileStart { id, name, size })
        }
        MSG_FILE_CHUNK => {
            let id = r.u32_le()?;
            let len = r.u32_le()? as usize;
            if len > MAX_FILE_CHUNK {
                return Err(ProtocolError::TooLarge(len as u32));
            }
            let data = r.bytes(len)?.to_vec();
            Ok(Message::FileChunk { id, data })
        }
        MSG_SPECIAL_KEY => Ok(Message::SpecialKey { kind: r.u8()? }),
        MSG_PRINT_OFFER => Ok(Message::PrintOffer {
            id: r.u32_le()?,
            name: r.string()?,
            size: r.u64_le()?,
        }),
        MSG_PRINT_RESULT => Ok(Message::PrintResult {
            id: r.u32_le()?,
            ok: r.u8()? != 0,
            note: r.string()?,
        }),
        MSG_PERMISSIONS => Ok(Message::Permissions {
            profile: crate::permissions::PermissionProfile::decode([r.u8()?, r.u8()?, r.u8()?]),
        }),
        MSG_SCAN_KEY => Ok(Message::ScanKey {
            scan_code: r.u16_le()?,
            flags: r.u8()?,
            down: r.u8()? != 0,
        }),
        MSG_FILE_END => Ok(Message::FileEnd { id: r.u32_le()? }),
        MSG_FILE_CANCEL => Ok(Message::FileCancel {
            id: r.u32_le()?,
            reason: r.u8()?,
        }),
        other => Err(ProtocolError::UnknownType(other)),
    }
}

/// Добавить префикс длины для TCP-потока.
pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let mut v = (body.len() as u32).to_le_bytes().to_vec();
    v.extend_from_slice(body);
    v
}

/// Декодер TCP-потока: накапливает байты и отдаёт готовые тела кадров.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, ProtocolError> {
        self.buf.extend_from_slice(data);
        let mut frames = Vec::new();
        loop {
            if self.buf.len() < 4 {
                break;
            }
            let len = u32::from_le_bytes(
                self.buf[..4]
                    .try_into()
                    .map_err(|_| ProtocolError::InvalidLength)?,
            );
            if len > MAX_FRAME_SIZE {
                return Err(ProtocolError::TooLarge(len));
            }
            if self.buf.len() < 4 + len as usize {
                break;
            }
            let frame = self.buf[4..4 + len as usize].to_vec();
            self.buf.drain(..4 + len as usize);
            frames.push(frame);
        }
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(msg: &Message) {
        let body = encode(msg);
        let back = decode(&body).expect("декодирование");
        assert_eq!(&back, msg);
    }

    #[test]
    fn test_hello_roundtrip() {
        roundtrip(&Message::ClientHello {
            pubkey: [7u8; 32],
            nonce: 42,
            client_id: 123456789,
        });
        roundtrip(&Message::HostHello {
            pubkey: [9u8; 32],
            nonce: 100,
            host_id: 987654321,
            auth_mode: AuthMode::Pin,
            session_id: 555,
        });
    }

    #[test]
    fn test_auth_roundtrip() {
        roundtrip(&Message::ClientAuth {
            pin_proof: [1u8; 32],
            has_pin: true,
            client_name: "Компьютер Иван".to_string(),
            client_os: "windows".to_string(),
            client_version: "0.4.0".to_string(),
        });
        roundtrip(&Message::HostAuthResult {
            accepted: false,
            reason: 1,
        });
    }

    #[test]
    fn test_video_frame_roundtrip() {
        roundtrip(&Message::VideoFrame {
            seq: 10,
            width: 1920,
            height: 1080,
            cursor_x: 100,
            cursor_y: 200,
            cursor_shape: cursor_shape::IBEAM,
            jpeg: vec![0xff, 0xd8, 0xff, 0x00],
        });
    }

    #[test]
    fn test_input_roundtrip() {
        roundtrip(&Message::MouseMove { x: 1, y: 2 });
        roundtrip(&Message::MouseButton {
            button: mouse_button::RIGHT,
            down: true,
        });
        roundtrip(&Message::MouseWheel { delta: -120 });
        roundtrip(&Message::KeyEvent {
            vk_code: 0x41,
            down: true,
            unicode: Some('а'),
        });
        roundtrip(&Message::KeyEvent {
            vk_code: 0x1b,
            down: false,
            unicode: None,
        });
    }

    #[test]
    fn test_control_roundtrip() {
        roundtrip(&Message::ClipboardText {
            text: "привет".to_string(),
        });
        roundtrip(&Message::ControlRequest { want: true });
        roundtrip(&Message::ControlState {
            owner_is_local: true,
            input_allowed: false,
        });
        roundtrip(&Message::OwnerTakeover { at_ms: 123456 });
        roundtrip(&Message::Disconnect { reason: 0 });
        roundtrip(&Message::Ping { ts: 1 });
        roundtrip(&Message::Pong { ts: 2 });
        roundtrip(&Message::SessionInfo {
            width: 1920,
            height: 1080,
            host_name: "ПК".to_string(),
        });
        roundtrip(&Message::InputToggle { allowed: false });
        roundtrip(&Message::Punch {
            session_id: 77,
            kind: 1,
        });
        roundtrip(&Message::AudioFrame {
            seq: 12,
            sample_rate: 48_000,
            channels: 2,
            pcm: vec![0, 1, 2, 3, 250, 251],
        });
        roundtrip(&Message::AudioRequest { want: true });
        roundtrip(&Message::FileStart {
            id: 3,
            name: "отчёт 2026.pdf".to_string(),
            size: 1_048_576,
        });
        roundtrip(&Message::FileChunk {
            id: 3,
            data: vec![9, 8, 7, 6],
        });
        roundtrip(&Message::FileEnd { id: 3 });
        roundtrip(&Message::FileCancel { id: 3, reason: 1 });
        roundtrip(&Message::SpecialKey {
            kind: special_key::CTRL_ALT_DEL,
        });
        roundtrip(&Message::PrintOffer {
            id: 9,
            name: "накладная.pdf".to_string(),
            size: 123_456,
        });
        roundtrip(&Message::PrintResult {
            id: 9,
            ok: true,
            note: "напечатано".to_string(),
        });
        for kind in crate::permissions::ProfileKind::ALL {
            roundtrip(&Message::Permissions {
                profile: crate::permissions::PermissionProfile::new(kind),
            });
        }
        roundtrip(&Message::ScanKey {
            scan_code: 0x1E,
            flags: scan_flags::EXTENDED,
            down: true,
        });
    }

    #[test]
    fn test_truncated_is_error() {
        assert!(decode(&[MSG_MOUSE_MOVE, 0x01]).is_err());
        assert!(decode(&[]).is_err());
    }

    #[test]
    fn test_unknown_type_is_error() {
        assert_eq!(
            decode(&[0x7f, 0x00]),
            Err(ProtocolError::UnknownType(0x7f))
        );
    }

    #[test]
    fn test_frame_decoder() {
        let body = encode(&Message::Ping { ts: 42 });
        let frame = encode_frame(&body);
        let mut dec = FrameDecoder::new();
        // подаём по частям
        let out = dec.push(&frame[..3]).unwrap();
        assert!(out.is_empty());
        let out = dec.push(&frame[3..]).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(decode(&out[0]).unwrap(), Message::Ping { ts: 42 });
    }
}
