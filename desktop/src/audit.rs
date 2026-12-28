//! Журнал событий Free-Desk: запись в `audit.jsonl` с ротацией и сроком хранения.
//!
//! Файл лежит рядом с настройками (`freodesk.json`), то есть в папке программы.
//! Когда он вырастает до предела (по умолчанию 8 МиБ), он переименовывается в
//! `audit-ГГГГММДД-ЧЧММСС.jsonl`, а записи идёт в свежий `audit.jsonl`.
//! Файлы старше срока хранения (по умолчанию 30 дней) удаляются при ротации.
//!
//! В журнал не попадают содержимое буфера обмена, содержимое файлов, нажатые
//! буквы и картинки экрана — только факты: кто, когда, что, с каким итогом.

use freodesk_core::audit::{AuditEvent, AuditRecord};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Сколько записей показывать в интерфейсе.
pub const VIEW_LIMIT: usize = 500;

struct Writer {
    dir: PathBuf,
    max_bytes: u64,
    retention_days: u64,
}

static WRITER: OnceLock<Mutex<Option<Writer>>> = OnceLock::new();

/// Номер текущей сессии (мс начала); 0 — сессии нет.
static SESSION: AtomicU64 = AtomicU64::new(0);

/// Начать сессию для журнала: возвращает её номер.
pub fn begin_session() -> u64 {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    SESSION.store(id, Ordering::SeqCst);
    id
}

/// Завершить сессию для журнала.
pub fn end_session() {
    SESSION.store(0, Ordering::SeqCst);
}

/// Номер текущей сессии.
pub fn session() -> u64 {
    SESSION.load(Ordering::SeqCst)
}

fn slot() -> &'static Mutex<Option<Writer>> {
    WRITER.get_or_init(|| Mutex::new(None))
}

/// Папка, где лежит журнал.
pub fn path_of(dir: &Path) -> PathBuf {
    dir.join("audit.jsonl")
}

/// Включить журнал: папка, предел размера файла и срок хранения в днях.
pub fn init(dir: PathBuf, max_bytes: u64, retention_days: u64) {
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut guard) = slot().lock() {
        *guard = Some(Writer {
            dir,
            max_bytes: max_bytes.max(64 * 1024),
            retention_days,
        });
    }
}

/// Журнал выключен в настройках.
pub fn disable() {
    if let Ok(mut guard) = slot().lock() {
        *guard = None;
    }
}

/// Записать событие.
pub fn record(record: AuditRecord) {
    let Ok(mut guard) = slot().lock() else {
        return;
    };
    let Some(writer) = guard.as_mut() else {
        return;
    };
    let _ = fs::create_dir_all(&writer.dir);
    let path = path_of(&writer.dir);
    writer.rotate_if_needed(&path);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{}", record.to_json());
    }
}

/// Удобная запись одной строкой: событие, сессия, участник.
pub fn log(event: AuditEvent, session_id: u64, actor: impl Into<String>) -> AuditRecord {
    let record = AuditRecord::new(event, session_id, actor);
    self::record(record.clone());
    record
}

/// Последние записи журнала (свежие в конце).
pub fn recent(limit: usize) -> Vec<AuditRecord> {
    let Ok(guard) = slot().lock() else {
        return Vec::new();
    };
    let Some(writer) = guard.as_ref() else {
        return Vec::new();
    };
    read_records(&path_of(&writer.dir), limit)
}

/// Прочитать последние записи из файла (в том числе после перезапуска).
pub fn read_records(path: &Path, limit: usize) -> Vec<AuditRecord> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut tail: Vec<String> = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        tail.push(line);
        if tail.len() > limit {
            tail.remove(0);
        }
    }
    tail.iter()
        .filter_map(|line| serde_json::from_str::<AuditRecord>(line).ok())
        .collect()
}

/// Путь к каталогу журнала (для кнопки «Открыть папку»).
pub fn dir() -> Option<PathBuf> {
    let guard = slot().lock().ok()?;
    guard.as_ref().map(|w| w.dir.clone())
}

/// Скопировать журнал в файл оператора (экспорт JSONL). Возвращает число строк.
pub fn export(dest: &Path) -> std::io::Result<usize> {
    let path = dir()
        .map(|d| path_of(&d))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "журнал выключен"))?;
    let text = fs::read_to_string(&path)?;
    fs::write(dest, &text)?;
    Ok(text.lines().filter(|l| !l.trim().is_empty()).count())
}

impl Writer {
    fn rotate_if_needed(&self, path: &Path) {
        let too_big = fs::metadata(path)
            .map(|m| m.len() >= self.max_bytes)
            .unwrap_or(false);
        if too_big {
            let stamp = freodesk_core::audit::timestamp_now()
                .replace(['-', ':'], "")
                .replace('T', "-")
                .replace('Z', "");
            let target = self.dir.join(format!("audit-{stamp}.jsonl"));
            let _ = fs::rename(path, target);
        }
        self.cleanup();
    }

    fn cleanup(&self) {
        if self.retention_days == 0 {
            return;
        }
        let max_age = Duration::from_secs(self.retention_days.saturating_mul(86_400));
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("audit-") || !name.ends_with(".jsonl") {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|modified| {
                    now.duration_since(modified)
                        .map(|age| age > max_age)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_reopen() {
        let dir = std::env::temp_dir().join(format!("freodesk-audit-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = path_of(&dir);
        let _ = fs::remove_file(&path);
        init(dir.clone(), 64 * 1024, 30);
        log(AuditEvent::SessionStart, 7, "Телефон");
        record(
            AuditRecord::new(AuditEvent::AuthFail, 7, "Неизвестный").with_result("denied"),
        );
        let records = read_records(&path, 10);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].event, AuditEvent::SessionStart);
        assert_eq!(records[1].session_id, 7);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_keeps_old_file() {
        let dir = std::env::temp_dir().join(format!("freodesk-rotate-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let _ = fs::remove_file(entry.path());
        }
        let path = path_of(&dir);
        // Пишем «старый» журнал больше предела и просим ротацию.
        let mut text = String::new();
        for _ in 0..2000 {
            text.push_str(&AuditRecord::new(AuditEvent::Hotkey, 1, "ПК").to_json());
            text.push('\n');
        }
        fs::write(&path, &text).unwrap();
        let writer = Writer {
            dir: dir.clone(),
            max_bytes: 64 * 1024,
            retention_days: 30,
        };
        writer.rotate_if_needed(&path);
        assert!(!path.exists(), "старый журнал должен быть переименован");
        let rotated: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("audit-"))
            .collect();
        assert_eq!(rotated.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
