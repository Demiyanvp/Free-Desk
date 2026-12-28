//! Общее состояние приложения: настройки, события для интерфейса,
//! канал отправки ввода в удалённую сессию.

use crate::config::{self, Config};
use freodesk_core::protocol::Message;
use freodesk_core::permissions::{PermissionProfile, PermissionSet, ProfileKind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

/// Кадр удалённого экрана для просмотра.
#[derive(Clone)]
pub struct FrameData {
    pub seq: u64,
    pub width: u16,
    pub height: u16,
    pub cursor: (u16, u16, u8),
    pub jpeg: Vec<u8>,
}

/// Запрос на подтверждение подключения, ожидающий решения пользователя.
pub struct ApprovalRequestUi {
    pub client_name: String,
    pub client_id: u32,
    pub respond: oneshot::Sender<bool>,
}

/// События фоновых задач для интерфейса.
pub enum UiEvent {
    Log(String),
    Error(String),
    Frame(FrameData),
    SessionStarted {
        peer_name: String,
        peer_id: u32,
        via: String,
    },
    SessionEnded {
        reason: String,
    },
    Approval(ApprovalRequestUi),
    /// Изменение состояния управления (кто управляет).
    Control {
        remote_active: bool,
        input_allowed: bool,
    },
    /// Промежуточный статус (например, «Ожидание подтверждения…»).
    Status(String),
    /// Задание печати получено полностью: имя, путь и номер задания.
    PrintReady {
        id: u32,
        name: String,
        path: String,
    },
}

pub struct Ctx {
    pub cfg: Mutex<Config>,
    pub ui_tx: mpsc::UnboundedSender<UiEvent>,
    pub ui_rx: Mutex<mpsc::UnboundedReceiver<UiEvent>>,
    /// Канал отправки ввода удалённому ПК (есть только у клиента).
    pub input_tx: Mutex<Option<mpsc::Sender<Message>>>,
    /// Отправка сообщений, когда этот компьютер — хост сессии.
    pub session_out: Mutex<Option<mpsc::Sender<Message>>>,
    /// Хост запущен и принимает подключения.
    pub host_running: AtomicBool,
    /// Требуется остановить приём подключений.
    pub host_cancel: AtomicBool,
    /// Номер запуска приёма: задачи прошлого запуска видят расхождение и завершаются.
    pub host_generation: AtomicU64,
    /// Слушатель локальной сети сейчас держит порт.
    pub lan_listening: AtomicBool,
    /// Требуется завершить активную сессию.
    pub session_kill: AtomicBool,
    /// Сессия активна.
    pub session_active: AtomicBool,
    /// Разрешён ли ввод от удалённой стороны (переключатель «Разрешить / Заблокировать ввод»).
    pub input_allowed: AtomicBool,
    /// Удалённая сторона сейчас управляет компьютером.
    pub remote_active: AtomicBool,
    /// Передавать ли звук с этого компьютера (настройка хоста).
    pub audio_enabled: AtomicBool,
    /// Клиент подключён в режиме «только просмотр»: ввод не отправляется.
    pub view_only: AtomicBool,
    /// Виртуальная мышь клиента, которая рисуется на экране ПК.
    pub overlay: std::sync::Arc<crate::overlay::OverlayState>,
    /// Задержка возврата управления владельцу, мс.
    pub owner_delay_ms: AtomicU64,
    /// Последний кадр для просмотра.
    pub last_frame: Mutex<Option<FrameData>>,
    /// Имя подключённого (для плашки сессии).
    pub peer_name: Mutex<String>,
    /// Способ подключения (LAN / сервер / ретрансляция).
    pub peer_via: Mutex<String>,
    /// Компьютеры, найденные в локальной сети последним поиском.
    pub lan_peers: Mutex<Vec<freodesk_core::discovery::LanPeer>>,
    /// Роль SSO, подтверждённая сервером: 0 — viewer, 1 — operator, 2 — admin.
    pub sso_role: AtomicU8,
    /// Профиль прав, который этот компьютер даёт клиентам (сторона хоста).
    grant_kind: AtomicU8,
    grant_bits: AtomicU16,
    /// Профиль прав, который назначил удалённый ПК (сторона клиента).
    remote_kind: AtomicU8,
    remote_bits: AtomicU16,
}

impl Ctx {
    pub fn new(cfg: Config) -> Arc<Self> {
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let allow = cfg.allow_input_by_default;
        let audio = cfg.audio_enabled;
        let delay = cfg.owner_return_delay_ms;
        let grant = cfg.permission_profile();
        let ctx = Arc::new(Self {
            cfg: Mutex::new(cfg),
            ui_tx,
            ui_rx: Mutex::new(ui_rx),
            input_tx: Mutex::new(None),
            session_out: Mutex::new(None),
            host_running: AtomicBool::new(false),
            host_cancel: AtomicBool::new(false),
            host_generation: AtomicU64::new(0),
            lan_listening: AtomicBool::new(false),
            session_kill: AtomicBool::new(false),
            session_active: AtomicBool::new(false),
            input_allowed: AtomicBool::new(allow),
            remote_active: AtomicBool::new(false),
            audio_enabled: AtomicBool::new(audio),
            view_only: AtomicBool::new(false),
            overlay: crate::overlay::OverlayState::new(),
            owner_delay_ms: AtomicU64::new(delay),
            last_frame: Mutex::new(None),
            peer_name: Mutex::new(String::new()),
            peer_via: Mutex::new(String::new()),
            lan_peers: Mutex::new(Vec::new()),
            sso_role: AtomicU8::new(2),
            grant_kind: AtomicU8::new(grant.kind.to_u8()),
            grant_bits: AtomicU16::new(grant.permissions.bits()),
            remote_kind: AtomicU8::new(ProfileKind::Full.to_u8()),
            remote_bits: AtomicU16::new(PermissionSet::all().bits()),
        });
        crate::overlay::spawn(ctx.overlay.clone());
        // Хук мыши и клавиатуры: нужен, чтобы перехват владельцем был мгновенным.
        crate::owner::spawn_hook();
        ctx
    }

    /// Профиль прав, который этот компьютер даёт клиентам.
    pub fn grant(&self) -> PermissionProfile {
        PermissionProfile {
            kind: ProfileKind::from_u8(self.grant_kind.load(Ordering::SeqCst)),
            permissions: PermissionSet::from_bits(self.grant_bits.load(Ordering::SeqCst)),
        }
    }

    /// Назначить профиль прав для новых подключений.
    pub fn set_grant(&self, profile: PermissionProfile) {
        self.grant_kind.store(profile.kind.to_u8(), Ordering::SeqCst);
        self.grant_bits
            .store(profile.permissions.bits(), Ordering::SeqCst);
    }

    /// Профиль прав, назначенный удалённым компьютером.
    pub fn remote(&self) -> PermissionProfile {
        PermissionProfile {
            kind: ProfileKind::from_u8(self.remote_kind.load(Ordering::SeqCst)),
            permissions: PermissionSet::from_bits(self.remote_bits.load(Ordering::SeqCst)),
        }
    }

    /// Запомнить профиль прав, присланный удалённой стороной.
    pub fn set_remote(&self, profile: PermissionProfile) {
        self.remote_kind.store(profile.kind.to_u8(), Ordering::SeqCst);
        self.remote_bits
            .store(profile.permissions.bits(), Ordering::SeqCst);
    }

    /// Разрешено ли удалённой стороной это право (сторона клиента).
    pub fn remote_allows(&self, flag: u16) -> bool {
        self.remote().permissions.has(flag)
    }

    pub fn snapshot(&self) -> Config {
        self.cfg.lock().expect("cfg").clone()
    }

    pub fn save(&self) {
        let cfg = self.snapshot();
        config::save(&cfg);
        self.owner_delay_ms
            .store(cfg.owner_return_delay_ms, Ordering::SeqCst);
    }

    pub fn emit(&self, ev: UiEvent) {
        let _ = self.ui_tx.send(ev);
    }

    pub fn log(&self, text: impl Into<String>) {
        self.emit(UiEvent::Log(text.into()));
    }

    pub fn error(&self, text: impl Into<String>) {
        self.emit(UiEvent::Error(text.into()));
    }

    pub fn status(&self, text: impl Into<String>) {
        self.emit(UiEvent::Status(text.into()));
    }

    pub fn take_rx(&self) -> std::sync::MutexGuard<'_, mpsc::UnboundedReceiver<UiEvent>> {
        self.ui_rx.lock().expect("ui_rx")
    }

    /// Отправить сообщение ввода удалённому ПК (клиентская сторона).
    ///
    /// Действие, которое удалённый ПК не разрешил своим профилем прав, не уходит
    /// вовсе — даже если интерфейс попробует его отправить.
    pub fn send_input(&self, msg: Message) {
        if !self.allowed_by_remote(&msg) {
            return;
        }
        if let Some(tx) = self.outbox() {
            let _ = tx.try_send(msg);
        }
    }

    /// Разрешено ли действие профилем прав удалённой стороны.
    fn allowed_by_remote(&self, msg: &Message) -> bool {
        match msg {
            Message::MouseMove { .. }
            | Message::MouseButton { .. }
            | Message::MouseWheel { .. }
            | Message::KeyEvent { .. } => self.remote_allows(PermissionSet::CONTROL_INPUT),
            Message::SpecialKey { .. } => self.remote_allows(PermissionSet::SPECIAL_KEYS),
            Message::ScanKey { .. } => self.remote_allows(PermissionSet::HOTKEYS),
            Message::ClipboardText { .. } => self.remote_allows(PermissionSet::CLIPBOARD_WRITE),
            Message::FileStart { .. }
            | Message::FileChunk { .. }
            | Message::FileEnd { .. }
            | Message::FileCancel { .. } => self.remote_allows(PermissionSet::FILE_TRANSFER),
            Message::AudioRequest { .. } => self.remote_allows(PermissionSet::AUDIO),
            _ => true,
        }
    }

    /// Канал отправки текущей сессии: сначала клиентский, потом хостовый.
    fn outbox(&self) -> Option<mpsc::Sender<Message>> {
        if let Ok(guard) = self.input_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                return Some(tx.clone());
            }
        }
        self.session_out.lock().ok().and_then(|g| g.clone())
    }

    /// Назначить канал отправки для стороны хоста (пока идёт сессия).
    pub fn set_session_out(&self, tx: Option<mpsc::Sender<Message>>) {
        if let Ok(mut slot) = self.session_out.lock() {
            *slot = tx;
        }
    }

    /// Отправить сообщение с ожиданием места в очереди.
    /// Нужно для файлов: терять куски нельзя. Вызывать только из обычного потока.
    pub fn send_input_blocking(&self, msg: Message) -> bool {
        if !self.allowed_by_remote(&msg) {
            return false;
        }
        match self.outbox() {
            Some(sender) => sender.blocking_send(msg).is_ok(),
            None => false,
        }
    }

    pub fn input_connected(&self) -> bool {
        self.outbox().is_some()
    }

    pub fn set_session_peer(&self, name: String, via: String) {
        if let Ok(mut g) = self.peer_name.lock() {
            *g = name;
        }
        if let Ok(mut g) = self.peer_via.lock() {
            *g = via;
        }
    }

    pub fn peer_label(&self) -> String {
        let name = self.peer_name.lock().map(|s| s.clone()).unwrap_or_default();
        if name.is_empty() {
            "Неизвестный пользователь".to_string()
        } else {
            name
        }
    }

    pub fn peer_via_label(&self) -> String {
        self.peer_via.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Завершить активную сессию по команде пользователя.
    pub fn request_disconnect(&self) {
        self.session_kill.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.input_tx.lock() {
            *g = None;
        }
        self.set_session_out(None);
    }
}
