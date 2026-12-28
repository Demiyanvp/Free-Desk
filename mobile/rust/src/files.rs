//! Приём и отправка файлов на телефоне.
//!
//! Куда складывать принятые файлы, сообщает приложение (папка приложения
//! в «Загрузках»). Приём идёт потоком: `FileStart` → куски → `FileEnd`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

/// Предельный размер принимаемого файла.
const MAX_FILE_SIZE: u64 = 8 * 1024 * 1024 * 1024;

struct Incoming {
    file: File,
    path: PathBuf,
    name: String,
    written: u64,
}

fn target_dir() -> &'static Mutex<PathBuf> {
    static DIR: OnceLock<Mutex<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| Mutex::new(PathBuf::from(".")))
}

fn incoming() -> &'static Mutex<HashMap<u32, Incoming>> {
    static MAP: OnceLock<Mutex<HashMap<u32, Incoming>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn events() -> &'static Mutex<Vec<String>> {
    static EVENTS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Строка для интерфейса (показывается всплывающим сообщением).
fn note(text: String) {
    if let Ok(mut list) = events().lock() {
        if list.len() > 16 {
            list.remove(0);
        }
        list.push(text);
    }
}

/// Показать сообщение в интерфейсе телефона (общая очередь событий).
pub fn log(text: &str) {
    note(text.to_string());
}

/// Забрать очередное сообщение о файлах.
pub fn take_event() -> Option<String> {
    events().lock().ok().and_then(|mut list| {
        if list.is_empty() {
            None
        } else {
            Some(list.remove(0))
        }
    })
}

/// Папка, в которую складываем принятые файлы.
pub fn set_dir(dir: String) {
    if let Ok(mut cell) = target_dir().lock() {
        let path = PathBuf::from(dir);
        let _ = fs::create_dir_all(&path);
        *cell = path;
    }
}

pub fn dir() -> PathBuf {
    target_dir()
        .lock()
        .map(|d| d.clone())
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// Идентификатор для исходящей передачи.
pub fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

/// Имя файла без каталогов и запрещённых символов.
fn safe_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_string();
    let mut out: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    if out.is_empty() || out == "." || out == ".." {
        out = "файл".to_string();
    }
    if out.chars().count() > 120 {
        out = out.chars().take(120).collect();
    }
    out
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.join(name);
    if !path.exists() {
        return path;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "файл".to_string());
    let ext = Path::new(name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for index in 1..1000 {
        path = dir.join(format!("{stem} ({index}){ext}"));
        if !path.exists() {
            return path;
        }
    }
    path
}

fn human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} Б")
    } else if value < KB * KB {
        format!("{:.1} КБ", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} МБ", value / (KB * KB))
    } else {
        format!("{:.2} ГБ", value / (KB * KB * KB))
    }
}

/// Начало приёма файла.
pub fn begin(id: u32, name: &str, size: u64) {
    let name = safe_name(name);
    if size > MAX_FILE_SIZE {
        note(format!("Файл «{name}» слишком большой — приём отменён"));
        return;
    }
    let dir = dir();
    let _ = fs::create_dir_all(&dir);
    let path = unique_path(&dir, &name);
    let file = match File::create(&path) {
        Ok(f) => f,
        Err(_) => {
            note(format!("Не удалось сохранить «{name}»"));
            return;
        }
    };
    if let Ok(mut map) = incoming().lock() {
        map.insert(
            id,
            Incoming {
                file,
                path,
                name: name.clone(),
                written: 0,
            },
        );
    }
    note(format!("Приём файла «{name}» ({})", human(size)));
}

/// Кусок файла.
pub fn write(id: u32, data: &[u8]) {
    let mut map = match incoming().lock() {
        Ok(m) => m,
        Err(_) => return,
    };
    let failed = match map.get_mut(&id) {
        Some(item) => {
            item.written += data.len() as u64;
            item.file.write_all(data).is_err()
        }
        None => false,
    };
    if failed {
        map.remove(&id);
        note("Ошибка записи файла".to_string());
    }
}

/// Файл принят полностью.
pub fn finish(id: u32) {
    let item = match incoming().lock() {
        Ok(mut map) => map.remove(&id),
        Err(_) => None,
    };
    if let Some(item) = item {
        let _ = item.file.sync_all();
        note(format!(
            "Файл сохранён: {} ({})",
            item.name,
            human(item.written)
        ));
    }
}

/// Приём отменён.
pub fn cancel(id: u32) {
    let item = match incoming().lock() {
        Ok(mut map) => map.remove(&id),
        Err(_) => None,
    };
    if let Some(item) = item {
        drop(item.file);
        let _ = fs::remove_file(&item.path);
        note(format!("Приём файла «{}» отменён", item.name));
    }
}
