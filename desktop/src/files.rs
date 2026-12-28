//! Передача файлов между компьютерами и телефоном.
//!
//! Протокол простой: `FileStart` (имя и размер) → набор `FileChunk` → `FileEnd`.
//! Принятые файлы складываются в «Загрузки\Free-Desk», отправка идёт из отдельного
//! потока с ожиданием места в очереди, чтобы куски не терялись.

use crate::ctx::{Ctx, UiEvent};
use freodesk_core::protocol::{Message, MAX_FILE_CHUNK};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Предельный размер принимаемого файла.
const MAX_FILE_SIZE: u64 = 8 * 1024 * 1024 * 1024;

struct Incoming {
    file: File,
    path: PathBuf,
    name: String,
    written: u64,
}

fn incoming() -> &'static Mutex<HashMap<u32, Incoming>> {
    static MAP: OnceLock<Mutex<HashMap<u32, Incoming>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Номера заданий, которые принимаются как документ на печать (а не файл).
fn print_jobs() -> &'static Mutex<HashMap<u32, String>> {
    static MAP: OnceLock<Mutex<HashMap<u32, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Отметить номер как задание печати: имя документа нужно для интерфейса.
pub fn mark_print(id: u32, name: &str) {
    if let Ok(mut map) = print_jobs().lock() {
        map.insert(id, name.to_string());
    }
}

fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

/// Папка для принятых файлов: «Загрузки\Free-Desk».
pub fn download_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let dir = base.join("Downloads").join("Free-Desk");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Имя файла без каталогов и запрещённых символов.
pub fn safe_name(name: &str) -> String {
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

/// Размер в человеческом виде.
pub fn human_size(bytes: u64) -> String {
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

/// Принятые файлы: имя, размер, время изменения (новые сверху).
pub fn received_files() -> Vec<(String, u64)> {
    let mut items: Vec<(String, u64)> = Vec::new();
    if let Ok(entries) = fs::read_dir(download_dir()) {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    items.push((entry.file_name().to_string_lossy().to_string(), meta.len()));
                }
            }
        }
    }
    items.sort_by(|a, b| b.0.to_lowercase().cmp(&a.0.to_lowercase()));
    items
}

/// Начало приёма файла.
pub fn begin(ctx: &Arc<Ctx>, id: u32, name: &str, size: u64) {
    let name = safe_name(name);
    if size > MAX_FILE_SIZE {
        ctx.log(format!(
            "Файл «{name}» слишком большой ({}) — приём отменён",
            human_size(size)
        ));
        return;
    }
    let dir = download_dir();
    let path = unique_path(&dir, &name);
    let file = match File::create(&path) {
        Ok(f) => f,
        Err(e) => {
            ctx.log(format!("Не удалось создать файл «{name}»: {e}"));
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
    ctx.log(format!("Приём файла «{name}» ({})", human_size(size)));
}

/// Очередной кусок файла.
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
    }
}

/// Файл принят полностью.
pub fn finish(ctx: &Arc<Ctx>, id: u32) {
    let item = match incoming().lock() {
        Ok(mut map) => map.remove(&id),
        Err(_) => None,
    };
    if let Some(item) = item {
        let _ = item.file.sync_all();
        let print_name = print_jobs().lock().ok().and_then(|mut m| m.remove(&id));
        if let Some(name) = print_name {
            ctx.log(format!(
                "Документ на печать получен: {name} ({})",
                human_size(item.written)
            ));
            ctx.emit(UiEvent::PrintReady {
                id,
                name,
                path: item.path.display().to_string(),
            });
        } else {
            ctx.log(format!(
                "Файл сохранён: {} ({})",
                item.path.display(),
                human_size(item.written)
            ));
        }
    }
}

/// Приём отменён.
pub fn cancel(ctx: &Arc<Ctx>, id: u32) {
    if let Ok(mut map) = print_jobs().lock() {
        map.remove(&id);
    }
    let item = match incoming().lock() {
        Ok(mut map) => map.remove(&id),
        Err(_) => None,
    };
    if let Some(item) = item {
        drop(item.file);
        let _ = fs::remove_file(&item.path);
        ctx.log(format!("Приём файла «{}» отменён", item.name));
    }
}

/// Отправить файл удалённой стороне (в отдельном потоке).
pub fn start_send(ctx: Arc<Ctx>, path: String) {
    let trimmed = path.trim().to_string();
    if trimmed.is_empty() {
        ctx.log("Укажите путь к файлу".to_string());
        return;
    }
    if !ctx.input_connected() {
        ctx.log("Нет подключения: отправлять файл некуда".to_string());
        return;
    }
    std::thread::spawn(move || {
        let path = PathBuf::from(&trimmed);
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                ctx.log(format!("Файл не найден: {e}"));
                return;
            }
        };
        if !meta.is_file() {
            ctx.log("Это не файл".to_string());
            return;
        }
        let size = meta.len();
        if size > MAX_FILE_SIZE {
            ctx.log(format!("Файл слишком большой: {}", human_size(size)));
            return;
        }
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "файл".to_string());
        let id = next_id();
        if !ctx.send_input_blocking(Message::FileStart {
            id,
            name: name.clone(),
            size,
        }) {
            ctx.log("Не удалось начать передачу файла".to_string());
            return;
        }
        let mut file = match File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                ctx.log(format!("Не удалось прочитать файл: {e}"));
                let _ = ctx.send_input_blocking(Message::FileCancel { id, reason: 1 });
                return;
            }
        };
        ctx.log(format!("Отправка файла «{name}» ({})", human_size(size)));
        let mut buffer = vec![0u8; MAX_FILE_CHUNK];
        let mut sent: u64 = 0;
        let mut next_report = (size / 5).max(1);
        loop {
            let read = match file.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    ctx.log(format!("Ошибка чтения файла: {e}"));
                    let _ = ctx.send_input_blocking(Message::FileCancel { id, reason: 1 });
                    return;
                }
            };
            let chunk = buffer[..read].to_vec();
            if !ctx.send_input_blocking(Message::FileChunk { id, data: chunk }) {
                ctx.log("Передача файла прервана".to_string());
                return;
            }
            sent += read as u64;
            // Небольшая пауза: очередь не забивается, мышь и клавиатура
            // продолжают работать во время передачи (~30 МБ/с).
            std::thread::sleep(Duration::from_millis(2));
            if sent >= next_report {
                next_report = sent + (size / 5).max(1);
                let percent = if size > 0 { sent * 100 / size } else { 100 };
                ctx.log(format!("Отправка «{name}»: {percent}%"));
            }
        }
        let _ = ctx.send_input_blocking(Message::FileEnd { id });
        ctx.log(format!(
            "Файл отправлен: {name} ({})",
            human_size(sent)
        ));
    });
}

/// Открыть папку с принятыми файлами в проводнике.
pub fn open_download_dir(ctx: &Arc<Ctx>) {
    let dir = download_dir();
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
    ctx.log(format!("Папка с файлами: {}", dir.display()));
}
