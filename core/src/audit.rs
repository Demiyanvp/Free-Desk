//! Журнал событий (аудит) в формате JSONL.
//!
//! Каждая строка — самостоятельный JSON-объект:
//!
//! ```json
//! {"timestamp":"2026-12-28T09:15:02Z","session_id":1735389302000,
//!  "actor":"Телефон","device_id":"123456789","event":"session_start",
//!  "result":"ok","metadata":{"via":"локальная сеть"}}
//! ```
//!
//! В журнал попадают **только факты**: кто, когда, что и с каким результатом.
//! Содержимое буфера обмена, файлов, нажатых букв и картинок экрана в записи
//! не попадает никогда — это отдельное решение, а не настройка.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// Тип события журнала.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditEvent {
    /// Начало сессии.
    SessionStart,
    /// Конец сессии.
    SessionEnd,
    /// Успешная проверка PIN или подтверждение владельца.
    AuthOk,
    /// Неверный PIN или отказ в подтверждении.
    AuthFail,
    /// Смена профиля прав или запрет действия.
    PermissionChange,
    /// Передача файла.
    FileTransfer,
    /// Задание печати.
    PrintJob,
    /// Служебная клавиша (`Ctrl+Alt+Del`).
    SpecialKey,
    /// Горячая клавиша или сочетание.
    Hotkey,
    /// Устройство добавлено в доверенные.
    DeviceTrust,
    /// Доверенное устройство отозвано.
    DeviceRevoke,
}

impl AuditEvent {
    /// Строковый код события (совпадает с JSON).
    pub fn code(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::SessionEnd => "session_end",
            Self::AuthOk => "auth_ok",
            Self::AuthFail => "auth_fail",
            Self::PermissionChange => "permission_change",
            Self::FileTransfer => "file_transfer",
            Self::PrintJob => "print_job",
            Self::SpecialKey => "special_key",
            Self::Hotkey => "hotkey",
            Self::DeviceTrust => "device_trust",
            Self::DeviceRevoke => "device_revoke",
        }
    }

    /// Русское название для интерфейса.
    pub fn title(self) -> &'static str {
        match self {
            Self::SessionStart => "начало сессии",
            Self::SessionEnd => "конец сессии",
            Self::AuthOk => "вход разрешён",
            Self::AuthFail => "вход отклонён",
            Self::PermissionChange => "права",
            Self::FileTransfer => "файл",
            Self::PrintJob => "печать",
            Self::SpecialKey => "служебная клавиша",
            Self::Hotkey => "горячая клавиша",
            Self::DeviceTrust => "устройство доверено",
            Self::DeviceRevoke => "устройство отозвано",
        }
    }
}

/// Одна запись журнала.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Время в UTC, ISO-8601 с секундами: `2026-12-28T09:15:02Z`.
    pub timestamp: String,
    /// Идентификатор сессии (миллисекунды начала; 0 — вне сессии).
    pub session_id: u64,
    /// Кто выполнил действие: имя устройства или «владелец ПК».
    pub actor: String,
    /// ID устройства, если известно.
    pub device_id: String,
    /// Тип события.
    pub event: AuditEvent,
    /// Итог: `ok`, `denied`, `error`.
    pub result: String,
    /// Подробности: путь способа подключения, имя файла, профиль прав.
    pub metadata: BTreeMap<String, String>,
}

impl AuditRecord {
    /// Запись без подробностей.
    pub fn new(event: AuditEvent, session_id: u64, actor: impl Into<String>) -> Self {
        Self {
            timestamp: timestamp_now(),
            session_id,
            actor: actor.into(),
            device_id: String::new(),
            event,
            result: "ok".to_string(),
            metadata: BTreeMap::new(),
        }
    }

    /// Указать ID устройства.
    pub fn with_device(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = device_id.into();
        self
    }

    /// Указать итог.
    pub fn with_result(mut self, result: impl Into<String>) -> Self {
        self.result = result.into();
        self
    }

    /// Добавить подробность.
    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }

    /// Строка JSON без перевода строки.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            format!(
                "{{\"timestamp\":\"{}\",\"event\":\"{}\",\"result\":\"error\"}}",
                self.timestamp,
                self.event.code()
            )
        })
    }

    /// Короткое описание для интерфейса: `12:34:56 вход разрешён — ok`.
    pub fn summary(&self) -> String {
        let time = self
            .timestamp
            .get(11..19)
            .unwrap_or(self.timestamp.as_str())
            .to_string();
        let mut text = format!("{time} {} · {}", self.event.title(), self.result);
        if !self.actor.is_empty() {
            text.push_str(&format!(" · {}", self.actor));
        }
        for (key, value) in &self.metadata {
            text.push_str(&format!(" · {key}={value}"));
        }
        text
    }
}

/// Текущее время в UTC строкой ISO-8601.
pub fn timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_timestamp(secs)
}

/// Время из секунд Unix → `ГГГГ-ММ-ДДTЧЧ:ММ:ССZ`.
pub fn format_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Дни с 1970-01-01 → гражданская дата (алгоритм Хауарда Хиннанта).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_of_epoch() {
        assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn timestamp_of_known_date() {
        // 2026-12-28T00:00:00Z
        assert_eq!(format_timestamp(1_798_416_000), "2026-12-28T00:00:00Z");
    }

    #[test]
    fn json_has_required_fields() {
        let record = AuditRecord::new(AuditEvent::AuthOk, 42, "Телефон")
            .with_device("123456789")
            .with_detail("via", "локальная сеть");
        let json = record.to_json();
        for key in [
            "\"timestamp\"",
            "\"session_id\"",
            "\"actor\"",
            "\"device_id\"",
            "\"event\"",
            "\"result\"",
            "\"metadata\"",
        ] {
            assert!(json.contains(key), "нет поля {key}: {json}");
        }
        assert!(json.contains("\"event\":\"auth_ok\""));
        assert!(json.contains("\"session_id\":42"));
    }

    #[test]
    fn metadata_is_stable_sorted() {
        let record = AuditRecord::new(AuditEvent::FileTransfer, 1, "ПК")
            .with_detail("b", "2")
            .with_detail("a", "1");
        let json = record.to_json();
        let a = json.find("\"a\"").unwrap();
        let b = json.find("\"b\"").unwrap();
        assert!(a < b, "ключи должны идти по алфавиту: {json}");
    }

    #[test]
    fn summary_has_time_and_event() {
        let mut record = AuditRecord::new(AuditEvent::SpecialKey, 1, "Телефон");
        record.timestamp = "2026-12-28T09:15:02Z".to_string();
        record.result = "ok".to_string();
        let text = record.summary();
        assert!(text.starts_with("09:15:02 служебная клавиша"));
    }
}
