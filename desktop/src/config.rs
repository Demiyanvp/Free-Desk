//! Конфигурация Free-Desk (файл `freodesk.json` рядом с `.exe`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn default_pin() -> String {
    // Не задаём PIN по умолчанию: безопаснее подтверждение в один клик.
    String::new()
}

fn default_auth_mode() -> String {
    "approval".to_string()
}

fn default_signal_port() -> u16 {
    21116
}

fn default_relay_port() -> u16 {
    21117
}

fn default_lan_port() -> u16 {
    21115
}

fn default_fps() -> u32 {
    20
}

fn default_quality() -> u8 {
    60
}

fn default_return_delay() -> u64 {
    1000
}

fn default_audit_size() -> u64 {
    8
}

fn default_audit_retention() -> u64 {
    30
}

fn default_profile_kind() -> u8 {
    freodesk_core::permissions::ProfileKind::Full.to_u8()
}

/// Доверенное устройство: подключается без подтверждения на этом компьютере.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedDevice {
    /// 9-значный ID устройства (у телефона он постоянный).
    pub id: u32,
    /// Имя устройства для интерфейса.
    #[serde(default)]
    pub name: String,
    /// Когда добавлено (мс с 1970 года).
    #[serde(default)]
    pub added_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// 9-значный ID этого компьютера.
    pub id: u32,
    /// Постоянный PIN (используется при режиме авторизации `pin`).
    #[serde(default = "default_pin")]
    pub pin: String,
    /// `approval` — подтверждение в один клик, `pin` — запрос PIN-кода.
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    /// Адрес своего сервера сигналинга (пусто — только локальная сеть).
    #[serde(default)]
    pub server_host: String,
    #[serde(default = "default_signal_port")]
    pub signal_port: u16,
    #[serde(default = "default_relay_port")]
    pub relay_port: u16,
    /// Порт прямых подключений по локальной сети.
    #[serde(default = "default_lan_port")]
    pub lan_port: u16,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_quality")]
    pub quality: u8,
    /// Задержка возврата управления владельцу ПК, мс.
    #[serde(default = "default_return_delay")]
    pub owner_return_delay_ms: u64,
    /// Перехватывать локальные горячие клавиши и отправлять их на удалённый ПК.
    #[serde(default)]
    pub intercept_hotkeys: bool,
    /// Передавать звук с этого компьютера подключённым клиентам.
    #[serde(default = "default_true")]
    pub audio_enabled: bool,
    /// Токен SSO (OpenID Connect), если сервер требует вход через провайдера.
    #[serde(default)]
    pub sso_token: String,
    /// Разрешить печать документов с этого ПК на принтер оператора.
    #[serde(default)]
    pub allow_print: bool,
    /// Локальный принтер оператора для печати полученных документов.
    #[serde(default)]
    pub print_printer: String,
    /// Вести журнал событий (JSONL рядом с настройками).
    #[serde(default = "default_true")]
    pub audit_enabled: bool,
    /// Предел размера файла журнала в мегабайтах (после — ротация).
    #[serde(default = "default_audit_size")]
    pub audit_max_mb: u64,
    /// Сколько дней хранить старые файлы журнала (0 — не удалять).
    #[serde(default = "default_audit_retention")]
    pub audit_retention_days: u64,
    /// Профиль прав, который этот компьютер даёт подключённым клиентам.
    #[serde(default = "default_profile_kind")]
    pub profile_kind: u8,
    /// Свои права для профиля «Свой набор».
    #[serde(default)]
    pub custom_permissions: u16,
    /// Разрешать удалённый ввод по умолчанию.
    #[serde(default = "default_true")]
    pub allow_input_by_default: bool,
    /// Принимать прямые подключения по локальной сети без сервера.
    #[serde(default = "default_true")]
    pub accept_lan: bool,
    /// Сообщать о себе в локальной сети (поиск компьютеров, UDP 21118).
    #[serde(default = "default_true")]
    pub lan_discovery: bool,
    /// Устройства, которым разрешено подключаться без подтверждения.
    #[serde(default)]
    pub trusted: Vec<TrustedDevice>,
    /// Последние адреса/ID, к которым подключались с этого компьютера.
    #[serde(default)]
    pub recent_targets: Vec<String>,
    /// Последний использованный ID/адрес для подключения.
    #[serde(default)]
    pub last_target: String,
    /// Пользователь подтвердил, что прочитал предупреждение безопасности.
    #[serde(default)]
    pub warning_ack: bool,
}

fn default_true() -> bool {
    true
}

impl Config {
    pub fn new_with_defaults() -> Self {
        let seed = freodesk_core::id::machine_seed();
        Self {
            id: freodesk_core::id::generate_id(&seed),
            pin: default_pin(),
            auth_mode: default_auth_mode(),
            server_host: String::new(),
            signal_port: default_signal_port(),
            relay_port: default_relay_port(),
            lan_port: default_lan_port(),
            fps: default_fps(),
            quality: default_quality(),
            owner_return_delay_ms: default_return_delay(),
            intercept_hotkeys: false,
            audio_enabled: true,
            sso_token: String::new(),
            allow_print: false,
            print_printer: String::new(),
            audit_enabled: true,
            audit_max_mb: default_audit_size(),
            audit_retention_days: default_audit_retention(),
            profile_kind: default_profile_kind(),
            custom_permissions: freodesk_core::permissions::PermissionSet::all().bits(),
            allow_input_by_default: true,
            accept_lan: true,
            lan_discovery: true,
            trusted: Vec::new(),
            recent_targets: Vec::new(),
            last_target: String::new(),
            warning_ack: false,
        }
    }

    /// Профиль прав для новых подключений к этому компьютеру.
    pub fn permission_profile(&self) -> freodesk_core::permissions::PermissionProfile {
        use freodesk_core::permissions::{PermissionProfile, PermissionSet, ProfileKind};
        let kind = ProfileKind::from_u8(self.profile_kind);
        if kind == ProfileKind::Custom {
            PermissionProfile::custom(PermissionSet::from_bits(self.custom_permissions))
        } else {
            PermissionProfile::new(kind)
        }
    }

    pub fn signal_addr(&self) -> String {
        format!("{}:{}", self.server_host.trim(), self.signal_port)
    }

    pub fn relay_addr(&self) -> String {
        format!("{}:{}", self.server_host.trim(), self.relay_port)
    }

    pub fn server_configured(&self) -> bool {
        !self.server_host.trim().is_empty()
    }

    /// Есть ли устройство в списке доверенных.
    pub fn is_trusted(&self, id: u32) -> bool {
        self.trusted.iter().any(|d| d.id == id)
    }

    /// Добавить устройство в доверенные (повторно не добавляется).
    pub fn trust(&mut self, id: u32, name: &str) {
        if id < 100_000_000 || self.is_trusted(id) {
            return;
        }
        self.trusted.push(TrustedDevice {
            id,
            name: name.to_string(),
            added_ms: now_ms(),
        });
    }

    /// Убрать устройство из доверенных.
    pub fn untrust(&mut self, id: u32) {
        self.trusted.retain(|d| d.id != id);
    }

    /// Запомнить адрес, к которому подключались (последние 8, без повторов).
    pub fn remember_target(&mut self, target: &str) {
        let t = target.trim();
        if t.is_empty() {
            return;
        }
        self.recent_targets.retain(|x| x != t);
        self.recent_targets.insert(0, t.to_string());
        self.recent_targets.truncate(8);
    }
}

/// Текущее время в миллисекундах.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Папка программы: там лежат `freodesk.json` и журнал `audit.jsonl`.
pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Путь к файлу настроек: рядом с исполняемым файлом (портативный режим).
pub fn config_path() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("freodesk.json")
}

pub fn load() -> Config {
    let path = config_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        match serde_json::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                if cfg.id < 100_000_000 {
                    cfg.id = freodesk_core::id::generate_id(&freodesk_core::id::machine_seed());
                }
                cfg.lan_port = cfg.lan_port.max(1024);
                cfg.fps = cfg.fps.clamp(1, 60);
                cfg.quality = cfg.quality.clamp(20, 95);
                return cfg;
            }
            Err(e) => {
                eprintln!("Не удалось прочитать freodesk.json: {e}. Созданы настройки по умолчанию.");
            }
        }
    }
    let cfg = Config::new_with_defaults();
    save(&cfg);
    cfg
}

pub fn save(cfg: &Config) {
    let path = config_path();
    match serde_json::to_string_pretty(cfg) {
        Ok(text) => {
            let _ = std::fs::write(&path, text);
        }
        Err(e) => eprintln!("Не удалось сохранить настройки: {e}"),
    }
}
