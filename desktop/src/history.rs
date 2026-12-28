//! История подключений к этому компьютеру.
//!
//! Хранится в файле `freodesk-history.json` рядом с `freodesk.json`, поэтому
//! последние подключения не пропадают после перезапуска программы.
//! Для каждой записи видно, **с какого устройства** подключались: имя устройства,
//! его 9-значный ID, адрес и способ подключения.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Сколько последних подключений помнить.
pub const LIMIT: usize = 40;

/// Одна запись истории.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Entry {
    /// Время подключения (мс с 1970 года).
    #[serde(default)]
    pub time_ms: u64,
    /// Имя устройства, с которого подключались.
    #[serde(default)]
    pub name: String,
    /// 9-значный ID этого устройства.
    #[serde(default)]
    pub id: u32,
    /// Адрес, откуда пришло подключение.
    #[serde(default)]
    pub addr: String,
    /// Способ: локальная сеть / через сервер.
    #[serde(default)]
    pub via: String,
    /// Итог: «подключено», «отклонено», «неверный PIN», «доверенное устройство».
    #[serde(default)]
    pub result: String,
    /// Устройство есть в списке доверенных.
    #[serde(default)]
    pub trusted: bool,
    /// Сколько подключений слилось в эту строку.
    #[serde(default = "one")]
    pub count: u32,
}

fn one() -> u32 {
    1
}

impl Entry {
    /// Устройство сейчас в списке доверенных?
    pub fn label(&self) -> String {
        let device = if self.name.trim().is_empty() {
            "неизвестное устройство".to_string()
        } else {
            self.name.clone()
        };
        if self.id >= 100_000_000 {
            format!("{device} (ID {})", freodesk_core::id::format_id(self.id))
        } else {
            device
        }
    }
}

/// Путь к файлу истории: рядом с исполняемым файлом.
pub fn path() -> PathBuf {
    let base = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("freodesk-history.json")
}

/// Прочитать историю. Ошибки чтения не считаем фатальными.
pub fn load() -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(path()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<Entry>>(&text).unwrap_or_default()
}

fn write_all(entries: &[Entry]) {
    if let Ok(text) = serde_json::to_string_pretty(entries) {
        let _ = std::fs::write(path(), text);
    }
}

/// Через сколько миллисекунд повторное подключение того же устройства
/// считается новым событием, а не продолжением предыдущего.
pub const MERGE_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Добавить запись в историю и вернуть обновлённый список.
///
/// Телефон переподключается по несколько раз за минуту (обрыв, смена сети,
/// перезапуск сервиса). Чтобы список не превращался в десять одинаковых строк,
/// повторное подключение того же устройства с тем же итогом в пределах
/// [`MERGE_WINDOW_MS`] не добавляет новую строку, а обновляет время и счётчик.
pub fn add(entry: Entry) -> Vec<Entry> {
    let mut entries = load();
    entries = merge(entries, entry);
    write_all(&entries);
    entries
}

/// Правило слияния записей без обращения к диску (удобно проверять в тестах).
pub fn merge(mut entries: Vec<Entry>, entry: Entry) -> Vec<Entry> {
    let fresh = entries
        .first()
        .map(|last| {
            last.id == entry.id
                && last.result == entry.result
                && entry.time_ms.saturating_sub(last.time_ms) < MERGE_WINDOW_MS
        })
        .unwrap_or(false);
    if fresh {
        let mut updated = entries.remove(0);
        updated.time_ms = entry.time_ms;
        updated.addr = entry.addr;
        updated.via = entry.via;
        updated.name = entry.name;
        updated.trusted = entry.trusted;
        updated.count = updated.count.saturating_add(1);
        entries.insert(0, updated);
    } else {
        let mut entry = entry;
        entry.count = entry.count.max(1);
        // Прошлые записи этого же устройства схлопываем в новую.
        entries.retain(|item| !(item.id == entry.id && item.result == entry.result));
        entries.insert(0, entry);
    }
    entries.truncate(LIMIT);
    entries
}

/// Сколько раз устройство подключалось подряд (для строки истории).
pub fn repeated(entries: &[Entry], index: usize) -> u32 {
    entries.get(index).map(|item| item.count).unwrap_or(1)
}

/// Очистить историю.
pub fn clear() {
    write_all(&[]);
}

/// Текущее время в миллисекундах.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Время записи в виде `дд.мм чч:мм` (местное время UTC+3, как в журнале).
pub fn fmt_time(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let secs_of_day = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    let _ = y;
    let h = (secs_of_day / 3600 + 3) % 24;
    let min = (secs_of_day % 3600) / 60;
    format!("{d:02}.{m:02} {h:02}:{min:02}")
}

/// Преобразование «дней с 1970-01-01» в календарную дату (алгоритм Хауарда Хиннанта).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_is_formatted() {
        // 2026-01-02 00:00 UTC → «02.01 03:00» (в интерфейсе время UTC+3)
        let ms = 1_767_312_000_000u64; // 2026-01-02T00:00:00Z
        assert_eq!(fmt_time(ms), "02.01 03:00");
    }

    fn entry(time_ms: u64, result: &str) -> Entry {
        Entry {
            time_ms,
            name: "Телефон".to_string(),
            id: 123_456_789,
            addr: "10.0.0.2:1".to_string(),
            via: "локальная сеть".to_string(),
            result: result.to_string(),
            trusted: false,
            count: 1,
        }
    }

    #[test]
    fn repeated_connections_merge_into_one_row() {
        let mut entries = Vec::new();
        for step in 0..10u64 {
            entries = merge(entries, entry(1_000 + step * 1_000, "подключено"));
        }
        assert_eq!(entries.len(), 1, "десять переподключений — одна строка");
        assert_eq!(entries[0].count, 10);
        assert_eq!(entries[0].time_ms, 10_000);
    }

    #[test]
    fn later_session_replaces_old_row_of_same_device() {
        let mut entries = Vec::new();
        entries = merge(entries, entry(1_000, "подключено"));
        let later = 1_000 + MERGE_WINDOW_MS + 1;
        entries = merge(entries, entry(later, "подключено"));
        // Одна строка на устройство: свежая запись вытесняет прошлую с тем же итогом.
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].time_ms, later);
        assert_eq!(entries[0].count, 1);
    }

    #[test]
    fn different_devices_stay_separate() {
        let mut entries = Vec::new();
        entries = merge(entries, entry(1_000, "подключено"));
        let mut other = entry(1_100, "подключено");
        other.id = 111_222_333;
        entries = merge(entries, other);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn different_result_is_new_row_and_drops_old() {
        let mut entries = Vec::new();
        entries = merge(entries, entry(1_000, "подключено"));
        entries = merge(entries, entry(1_500, "отклонено"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].result, "отклонено");
        // Повторный успешный вход убирает прошлую успешную строку, но не отказ.
        entries = merge(entries, entry(2_000, "подключено"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].count, 1);
    }

    #[test]
    fn entry_label_uses_name_and_id() {
        let e = Entry {
            name: "Телефон Pixel 6".to_string(),
            id: 123_456_789,
            ..Entry::default()
        };
        assert_eq!(e.label(), "Телефон Pixel 6 (ID 123 456 789)");
    }
}
