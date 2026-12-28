//! Реестр устройств и условный доступ.
//!
//! Реестр помнит, с каких устройств подключались, чем они представились
//! (имя, ОС, версия клиента), когда их видели в последний раз, их теги, группу
//! и состояние доверия (`trusted` / `blocked`).
//!
//! Политика условного доступа проверяет ОС, версию клиента, адрес и время суток.
//! Если устройство не подходит под политику, оно либо не подключается вовсе,
//! либо получает понижение прав до «только просмотр» — это настройка политики.

use crate::permissions::{PermissionProfile, PermissionSet};
use serde::{Deserialize, Serialize};

/// Состояние доверия устройства.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrustState {
    /// Обычное устройство: подключается по PIN или подтверждению.
    #[default]
    Unknown,
    /// Доверенное: подключается без запроса подтверждения.
    Trusted,
    /// Заблокированное: не подключается даже с верным PIN.
    Blocked,
}

impl TrustState {
    /// Название для интерфейса.
    pub fn title(self) -> &'static str {
        match self {
            Self::Unknown => "обычное",
            Self::Trusted => "доверенное",
            Self::Blocked => "заблокировано",
        }
    }
}

/// Кто подключается — данные из рукопожатия.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// 9-значный ID устройства.
    pub id: u32,
    /// Имя устройства, которое оно сообщило.
    pub name: String,
    /// Операционная система (`windows`, `android`, `linux`, `macos`).
    pub os: String,
    /// Версия клиента, например `0.4.0`.
    pub version: String,
    /// Адрес, с которого пришло подключение (без порта).
    pub ip: String,
    /// Текущий час по местному времени владельца (0–23).
    pub hour: u8,
}

/// Запись реестра.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// ID устройства.
    pub id: u32,
    /// Имя, которое устройство сообщило последним.
    #[serde(default)]
    pub name: String,
    /// ОС устройства.
    #[serde(default)]
    pub os: String,
    /// Версия клиента.
    #[serde(default)]
    pub version: String,
    /// Последний известный адрес.
    #[serde(default)]
    pub last_ip: String,
    /// Время последнего подключения, мс от эпохи (0 — ни разу).
    #[serde(default)]
    pub last_seen_ms: u64,
    /// Теги («дом», «офис», «бухгалтерия»).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Группа устройства.
    #[serde(default)]
    pub group: String,
    /// Состояние доверия.
    #[serde(default)]
    pub state: TrustState,
}

impl DeviceRecord {
    /// Новая запись для устройства.
    pub fn new(info: &DeviceInfo) -> Self {
        Self {
            id: info.id,
            name: info.name.clone(),
            os: info.os.clone(),
            version: info.version.clone(),
            last_ip: info.ip.clone(),
            last_seen_ms: 0,
            tags: Vec::new(),
            group: String::new(),
            state: TrustState::Unknown,
        }
    }

    /// Обновить данные из нового подключения.
    pub fn touch(&mut self, info: &DeviceInfo, at_ms: u64) {
        if !info.name.is_empty() {
            self.name = info.name.clone();
        }
        if !info.os.is_empty() {
            self.os = info.os.clone();
        }
        if !info.version.is_empty() {
            self.version = info.version.clone();
        }
        if !info.ip.is_empty() {
            self.last_ip = info.ip.clone();
        }
        self.last_seen_ms = at_ms;
    }

    /// Подпись для интерфейса: имя, ОС, версия.
    pub fn label(&self) -> String {
        let mut parts = vec![if self.name.is_empty() {
            "Без имени".to_string()
        } else {
            self.name.clone()
        }];
        if !self.os.is_empty() {
            parts.push(self.os.clone());
        }
        if !self.version.is_empty() {
            parts.push(format!("v{}", self.version));
        }
        parts.join(" · ")
    }
}

/// Что делать, если устройство не соответствует политике.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MismatchAction {
    /// Отказать в подключении.
    #[default]
    Deny,
    /// Подключить, но только в режиме просмотра.
    ViewOnly,
}

impl MismatchAction {
    /// Название для интерфейса.
    pub fn title(self) -> &'static str {
        match self {
            Self::Deny => "отказать в подключении",
            Self::ViewOnly => "понизить права до «только просмотр»",
        }
    }
}

/// Условный доступ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessPolicy {
    /// Политика включена.
    #[serde(default)]
    pub enabled: bool,
    /// Разрешённые ОС (пусто — любые).
    #[serde(default)]
    pub allow_os: Vec<String>,
    /// Минимальная версия клиента (пусто — любая).
    #[serde(default)]
    pub min_version: String,
    /// Разрешённые адреса или префиксы (`192.168.`, `10.0.0.`); пусто — любые.
    #[serde(default)]
    pub allow_ips: Vec<String>,
    /// Разрешённые часы (начало, конец) по местному времени; `None` — круглосуточно.
    #[serde(default)]
    pub hours: Option<(u8, u8)>,
    /// Требовать вход через SSO (B1); пока только проверка факта.
    #[serde(default)]
    pub require_sso: bool,
    /// Что делать при несоответствии.
    #[serde(default)]
    pub on_mismatch: MismatchAction,
}

impl Default for AccessPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_os: Vec::new(),
            min_version: String::new(),
            allow_ips: Vec::new(),
            hours: None,
            require_sso: false,
            on_mismatch: MismatchAction::Deny,
        }
    }
}

/// Решение по устройству.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessDecision {
    /// Подключать как обычно.
    Allow,
    /// Не подключать, причина для журнала.
    Deny(String),
    /// Подключить, но с ограниченным профилем.
    Downgrade(PermissionProfile, String),
}

impl AccessPolicy {
    /// Проверить устройство.
    pub fn evaluate(&self, info: &DeviceInfo, sso: bool) -> AccessDecision {
        if !self.enabled {
            return AccessDecision::Allow;
        }
        let reason = if let Some(reason) = self.check(info, sso) {
            reason
        } else {
            return AccessDecision::Allow;
        };
        match self.on_mismatch {
            MismatchAction::Deny => AccessDecision::Deny(reason),
            MismatchAction::ViewOnly => AccessDecision::Downgrade(
                PermissionProfile::custom(PermissionSet::from_bits(PermissionSet::VIEW_SCREEN)),
                reason,
            ),
        }
    }

    /// Первое нарушение политики, если оно есть.
    fn check(&self, info: &DeviceInfo, sso: bool) -> Option<String> {
        if !self.allow_os.is_empty() {
            let os = info.os.to_lowercase();
            let allowed = self
                .allow_os
                .iter()
                .any(|item| item.trim().eq_ignore_ascii_case(&os));
            if !allowed {
                return Some(format!("ОС «{}» не разрешена политикой", info.os));
            }
        }
        if !self.min_version.trim().is_empty() && !version_at_least(&info.version, &self.min_version)
        {
            return Some(format!(
                "версия клиента {} старше минимальной {}",
                if info.version.is_empty() {
                    "неизвестна"
                } else {
                    info.version.as_str()
                },
                self.min_version
            ));
        }
        if !self.allow_ips.is_empty() {
            let allowed = self
                .allow_ips
                .iter()
                .map(|item| item.trim())
                .filter(|item| !item.is_empty())
                .any(|item| info.ip.starts_with(item));
            if !allowed {
                return Some(format!("адрес {} не разрешён политикой", info.ip));
            }
        }
        if let Some((from, to)) = self.hours {
            let hour = info.hour.min(23);
            let inside = if from <= to {
                hour >= from && hour < to
            } else {
                hour >= from || hour < to
            };
            if !inside {
                return Some(format!(
                    "время {hour:02}:00 вне разрешённого окна {from:02}:00–{to:02}:00"
                ));
            }
        }
        if self.require_sso && !sso {
            return Some("требуется вход через SSO".to_string());
        }
        None
    }
}

/// Сравнение версий вида `0.4.0` (числовые части, недостающие считаются нулями).
pub fn version_at_least(actual: &str, required: &str) -> bool {
    let parts = |text: &str| -> Vec<u32> {
        text.trim()
            .trim_start_matches('v')
            .split(['.', '-', '+'])
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let a = parts(actual);
    let b = parts(required);
    for index in 0..a.len().max(b.len()) {
        let left = *a.get(index).unwrap_or(&0);
        let right = *b.get(index).unwrap_or(&0);
        if left != right {
            return left > right;
        }
    }
    true
}

/// Реестр устройств вместе с политикой условного доступа.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DeviceRegistry {
    /// Известные устройства.
    #[serde(default)]
    pub devices: Vec<DeviceRecord>,
    /// Политика условного доступа.
    #[serde(default)]
    pub policy: AccessPolicy,
}

impl DeviceRegistry {
    /// Найти устройство по ID.
    pub fn get(&self, id: u32) -> Option<&DeviceRecord> {
        self.devices.iter().find(|device| device.id == id)
    }

    /// Найти устройство по ID для изменения.
    pub fn get_mut(&mut self, id: u32) -> Option<&mut DeviceRecord> {
        self.devices.iter_mut().find(|device| device.id == id)
    }

    /// Запомнить подключение: обновить или добавить запись.
    pub fn remember(&mut self, info: &DeviceInfo, at_ms: u64) -> &mut DeviceRecord {
        if let Some(index) = self.devices.iter().position(|device| device.id == info.id) {
            self.devices[index].touch(info, at_ms);
            return &mut self.devices[index];
        }
        let mut record = DeviceRecord::new(info);
        record.last_seen_ms = at_ms;
        self.devices.push(record);
        let last = self.devices.len() - 1;
        &mut self.devices[last]
    }

    /// Заблокировать или разблокировать устройство.
    pub fn set_state(&mut self, id: u32, state: TrustState) -> bool {
        match self.get_mut(id) {
            Some(record) => {
                record.state = state;
                true
            }
            None => false,
        }
    }

    /// Заблокированные устройства — список для рукопожатия.
    pub fn blocked_ids(&self) -> Vec<u32> {
        self.devices
            .iter()
            .filter(|device| device.state == TrustState::Blocked)
            .map(|device| device.id)
            .collect()
    }

    /// Доверенные устройства — список для рукопожатия.
    pub fn trusted_ids(&self) -> Vec<u32> {
        self.devices
            .iter()
            .filter(|device| device.state == TrustState::Trusted)
            .map(|device| device.id)
            .collect()
    }

    /// Проверить устройство по политике.
    pub fn evaluate(&self, info: &DeviceInfo, sso: bool) -> AccessDecision {
        if let Some(record) = self.get(info.id) {
            if record.state == TrustState::Blocked {
                return AccessDecision::Deny("устройство заблокировано".to_string());
            }
        }
        self.policy.evaluate(info, sso)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(os: &str, version: &str, ip: &str, hour: u8) -> DeviceInfo {
        DeviceInfo {
            id: 123_456_789,
            name: "Телефон".to_string(),
            os: os.to_string(),
            version: version.to_string(),
            ip: ip.to_string(),
            hour,
        }
    }

    #[test]
    fn disabled_policy_allows_everyone() {
        let policy = AccessPolicy::default();
        assert_eq!(
            policy.evaluate(&info("android", "0.1.0", "203.0.113.5", 3), false),
            AccessDecision::Allow
        );
    }

    #[test]
    fn os_mismatch_denies() {
        let policy = AccessPolicy {
            enabled: true,
            allow_os: vec!["windows".to_string()],
            ..Default::default()
        };
        assert!(matches!(
            policy.evaluate(&info("android", "0.4.0", "10.0.0.2", 12), false),
            AccessDecision::Deny(_)
        ));
    }

    #[test]
    fn old_version_denies_but_new_passes() {
        let policy = AccessPolicy {
            enabled: true,
            min_version: "0.4.0".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            policy.evaluate(&info("windows", "0.3.1", "10.0.0.2", 12), false),
            AccessDecision::Deny(_)
        ));
        assert_eq!(
            policy.evaluate(&info("windows", "0.4.0", "10.0.0.2", 12), false),
            AccessDecision::Allow
        );
    }

    #[test]
    fn ip_prefix_and_hours() {
        let policy = AccessPolicy {
            enabled: true,
            allow_ips: vec!["192.168.".to_string()],
            hours: Some((9, 18)),
            ..Default::default()
        };
        assert_eq!(
            policy.evaluate(&info("windows", "0.4.0", "192.168.1.5", 10), false),
            AccessDecision::Allow
        );
        assert!(matches!(
            policy.evaluate(&info("windows", "0.4.0", "192.168.1.5", 20), false),
            AccessDecision::Deny(_)
        ));
        assert!(matches!(
            policy.evaluate(&info("windows", "0.4.0", "10.1.1.1", 10), false),
            AccessDecision::Deny(_)
        ));
    }

    #[test]
    fn downgrade_keeps_only_screen() {
        let policy = AccessPolicy {
            enabled: true,
            allow_os: vec!["windows".to_string()],
            on_mismatch: MismatchAction::ViewOnly,
            ..Default::default()
        };
        match policy.evaluate(&info("android", "0.4.0", "10.0.0.2", 12), false) {
            AccessDecision::Downgrade(profile, _) => {
                assert!(profile.allows(PermissionSet::VIEW_SCREEN));
                assert!(!profile.allows(PermissionSet::CONTROL_INPUT));
                assert!(!profile.allows(PermissionSet::FILE_TRANSFER));
            }
            other => panic!("ожидалось понижение прав, получено {other:?}"),
        }
    }

    #[test]
    fn registry_remembers_devices() {
        let mut registry = DeviceRegistry::default();
        let first = info("windows", "0.4.0", "10.0.0.2", 12);
        registry.remember(&first, 1000);
        let mut second = first.clone();
        second.version = "0.4.1".to_string();
        second.ip = "10.0.0.9".to_string();
        registry.remember(&second, 2000);
        assert_eq!(registry.devices.len(), 1);
        let record = registry.get(first.id).unwrap();
        assert_eq!(record.version, "0.4.1");
        assert_eq!(record.last_ip, "10.0.0.9");
        assert_eq!(record.last_seen_ms, 2000);
    }

    #[test]
    fn blocked_device_is_denied_even_without_policy() {
        let mut registry = DeviceRegistry::default();
        let device = info("windows", "0.4.0", "10.0.0.2", 12);
        registry.remember(&device, 1);
        registry.set_state(device.id, TrustState::Blocked);
        assert_eq!(registry.blocked_ids(), vec![device.id]);
        assert!(matches!(
            registry.evaluate(&device, false),
            AccessDecision::Deny(_)
        ));
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(version_at_least("0.10.0", "0.9.9"));
        assert!(!version_at_least("0.3.1", "0.4"));
        assert!(version_at_least("1.0", "1.0.0"));
        assert!(version_at_least("v0.4.2", "0.4.2"));
        assert!(!version_at_least("", "0.4.0"));
    }

    #[test]
    fn registry_json_roundtrip() {
        let mut registry = DeviceRegistry::default();
        registry.remember(&info("android", "0.4.0", "10.0.0.2", 12), 42);
        registry.policy.enabled = true;
        registry.policy.hours = Some((8, 20));
        let text = serde_json::to_string(&registry).unwrap();
        let back: DeviceRegistry = serde_json::from_str(&text).unwrap();
        assert_eq!(back, registry);
    }
}
