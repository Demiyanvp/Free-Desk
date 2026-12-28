//! Реестр устройств на этом компьютере (файл `devices.json`).
//!
//! Хранит всё, что нужно для решений об условном доступе: кто подключался,
//! чем представился, когда его видели последний раз, теги, группу, состояние
//! доверия и саму политику. Агент проверяет реестр до PIN-кода (заблокированные)
//! и сразу после рукопожатия (ОС, версия, адрес, время).

use freodesk_core::devices::{AccessDecision, DeviceInfo, DeviceRegistry, TrustState};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

fn slot() -> &'static Mutex<DeviceRegistry> {
    static REG: OnceLock<Mutex<DeviceRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(DeviceRegistry::default()))
}

/// Путь к файлу реестра: рядом с настройками.
pub fn path() -> PathBuf {
    crate::config::app_dir().join("devices.json")
}

/// Прочитать реестр с диска (при старте программы).
pub fn load() {
    let mut registry: DeviceRegistry = std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    // Доверенные устройства из старых настроек переносим в реестр.
    let cfg = crate::config::load();
    for device in cfg.trusted.iter() {
        if registry.get(device.id).is_none() {
            let info = DeviceInfo {
                id: device.id,
                name: device.name.clone(),
                ..Default::default()
            };
            registry.remember(&info, 0);
        }
        registry.set_state(device.id, TrustState::Trusted);
    }
    if let Ok(mut guard) = slot().lock() {
        *guard = registry;
    }
    save();
}

/// Сохранить реестр на диск.
pub fn save() {
    let text = slot()
        .lock()
        .ok()
        .and_then(|registry| serde_json::to_string_pretty(&*registry).ok());
    if let Some(text) = text {
        let _ = std::fs::write(path(), text);
    }
}

/// Текущая политика условного доступа.
pub fn policy() -> freodesk_core::devices::AccessPolicy {
    slot()
        .lock()
        .map(|registry| registry.policy.clone())
        .unwrap_or_default()
}

/// Заменить политику условного доступа.
pub fn set_policy(policy: freodesk_core::devices::AccessPolicy) {
    if let Ok(mut registry) = slot().lock() {
        registry.policy = policy;
    }
    save();
}

/// Копия реестра для интерфейса.
pub fn snapshot() -> DeviceRegistry {
    slot().lock().map(|guard| guard.clone()).unwrap_or_default()
}

/// Запомнить подключение и вернуть итоговое решение по доступу.
pub fn remember(info: &DeviceInfo) -> AccessDecision {
    let mut decision = AccessDecision::Allow;
    if let Ok(mut registry) = slot().lock() {
        let previous = registry.get(info.id).map(|record| record.state);
        registry.remember(info, crate::config::now_ms());
        // Явно доверенное или заблокированное состояние не сбрасываем.
        if let Some(state) = previous {
            if let Some(record) = registry.get_mut(info.id) {
                record.state = state;
            }
        }
        decision = registry.evaluate(info, false);
    }
    save();
    decision
}

/// Заблокированные устройства — для рукопожатия.
pub fn blocked_ids() -> Vec<u32> {
    slot()
        .lock()
        .map(|registry| registry.blocked_ids())
        .unwrap_or_default()
}

/// Отметить устройство доверенным или обычным.
pub fn set_trust(id: u32, state: TrustState) {
    if let Ok(mut registry) = slot().lock() {
        registry.set_state(id, state);
    }
    save();
}

/// Заблокировать устройство.
pub fn block(id: u32) {
    if let Ok(mut registry) = slot().lock() {
        registry.set_state(id, TrustState::Blocked);
    }
    save();
}

/// Снять блокировку.
pub fn unblock(id: u32) {
    if let Ok(mut registry) = slot().lock() {
        registry.set_state(id, TrustState::Unknown);
    }
    save();
}

/// Изменить теги или группу устройства.
pub fn set_meta(id: u32, tags: Vec<String>, group: String) {
    if let Ok(mut registry) = slot().lock() {
        if let Some(record) = registry.get_mut(id) {
            record.tags = tags;
            record.group = group;
        }
    }
    save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_points_to_device_file() {
        assert!(path().to_string_lossy().ends_with("devices.json"));
    }

    #[test]
    fn blocking_roundtrip() {
        let id = 987_654_321;
        let info = DeviceInfo {
            id,
            name: "Тестовое".to_string(),
            os: "windows".to_string(),
            version: "0.4.0".to_string(),
            ip: "10.0.0.5".to_string(),
            hour: 12,
        };
        let _ = remember(&info);
        block(id);
        assert!(blocked_ids().contains(&id));
        let decision = remember(&info);
        assert!(matches!(decision, AccessDecision::Deny(_)));
        unblock(id);
        assert!(!blocked_ids().contains(&id));
    }
}
