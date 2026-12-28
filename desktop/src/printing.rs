//! Печать с управляемого ПК на принтер оператора.
//!
//! Как это устроено без собственного драйвера печати:
//!
//! 1. На управляемом ПК создаётся виртуальный принтер **«Free-Desk Printer»**
//!    (порт — локальный файл в папке `spool`). Он ставится одной кнопкой через
//!    PowerShell и использует штатный драйвер Windows «Microsoft Print to PDF»,
//!    поэтому установка не требует подписанного драйвера от нас;
//! 2. всё, что печатается на этот принтер, попадает файлом в папку `spool`;
//! 3. папка наблюдаемая: пока идёт сессия и владелец ПК разрешил печать
//!    (`allow_print` + право «печать» в профиле), файл уходит оператору
//!    **существующим файловым каналом** с отдельным типом задания `PrintOffer`;
//! 4. оператор выбирает свой локальный принтер и нажимает «Печать» — документ
//!    отправляется на печать штатными средствами Windows, а результат
//!    возвращается агенту (`PrintResult`) и попадает в журнал.
//!
//! Содержимое документов в журнал не пишется: только имя файла, размер и итог.

use crate::ctx::Ctx;
use freodesk_core::protocol::{Message, MAX_FILE_CHUNK};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Имя виртуального принтера на управляемом ПК.
pub const PRINTER_NAME: &str = "Free-Desk Printer";

/// Расширения, которые считаем готовыми заданиями печати.
const SPOOL_EXTENSIONS: [&str; 5] = ["pdf", "prn", "ps", "xps", "oxps"];

/// Папка обмена заданиями печати.
pub fn spool_dir() -> PathBuf {
    let dir = crate::config::app_dir().join("spool");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Отправить документ на локальный принтер оператора.
pub fn print_file(path: &str, printer: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(format!("Файл не найден: {path}"));
    }
    #[cfg(windows)]
    {
        let script = if printer.trim().is_empty() {
            format!("Start-Process -FilePath '{}' -Verb Print", path.replace('\'', "''"))
        } else {
            format!(
                "Start-Process -FilePath '{}' -Verb PrintTo -ArgumentList '{}'",
                path.replace('\'', "''"),
                printer.replace('\'', "''")
            )
        };
        run_powershell(&script).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let _ = printer;
        let _ = run_powershell(&format!("lp '{}'", path.replace('\'', "''")));
        Err("Печать поддерживается только на Windows".to_string())
    }
}

/// Список локальных принтеров оператора.
pub fn list_printers() -> Vec<String> {
    #[cfg(windows)]
    {
        match run_powershell("Get-Printer | Select-Object -ExpandProperty Name") {
            Ok(text) => text
                .lines()
                .map(|line| line.trim().to_string())
                .filter(|line| !line.is_empty())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Установить виртуальный принтер «Free-Desk Printer» (нужны права администратора).
pub fn install_virtual_printer() -> Result<String, String> {
    let spool = spool_dir();
    let spool_text = spool.display().to_string();
    #[cfg(windows)]
    {
        let script = format!(
            r#"$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path '{dir}' | Out-Null
$port = '{dir}\job.prn'
if (-not (Get-PrinterPort -Name $port -ErrorAction SilentlyContinue)) {{
  Add-PrinterPort -Name $port
}}
if (-not (Get-Printer -Name '{name}' -ErrorAction SilentlyContinue)) {{
  Add-Printer -Name '{name}' -DriverName 'Microsoft Print to PDF' -PortName $port
}}
Get-Printer -Name '{name}' | Select-Object -ExpandProperty Name"#,
            dir = spool_text.replace('\'', "''"),
            name = PRINTER_NAME
        );
        run_powershell(&script)
    }
    #[cfg(not(windows))]
    {
        let _ = spool_text;
        Err("Виртуальный принтер ставится только на Windows".to_string())
    }
}

/// Наблюдать за папкой печати: новые задания уходят оператору файловым каналом.
pub fn spawn_spool_watcher(ctx: Arc<Ctx>, stop: Arc<AtomicBool>) {
    let dir = spool_dir();
    let sent_dir = dir.join("sent");
    let _ = fs::create_dir_all(&sent_dir);
    std::thread::Builder::new()
        .name("freodesk-print".to_string())
        .spawn(move || {
            let mut next_id: u32 = 1;
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1200));
                if ctx.session_kill.load(Ordering::SeqCst) || !ctx.session_active.load(Ordering::SeqCst)
                {
                    continue;
                }
                collect_and_send(&ctx, &dir, &sent_dir, &mut next_id);
            }
        })
        .ok();
}

fn collect_and_send(ctx: &Arc<Ctx>, dir: &Path, sent_dir: &Path, next_id: &mut u32) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !SPOOL_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        // Файл ещё дописывается драйвером — ждём, пока размер перестанет меняться.
        let first = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        std::thread::sleep(Duration::from_millis(400));
        let second = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if first == 0 || first != second {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "документ".to_string());
        if send_job(ctx, &path, &name, second, next_id) {
            let target = sent_dir.join(&name);
            let _ = fs::rename(&path, &target);
        }
    }
}

/// Передать документ оператору: `PrintOffer` + обычные `FileStart/Chunk/End`.
fn send_job(ctx: &Arc<Ctx>, path: &Path, name: &str, size: u64, next_id: &mut u32) -> bool {
    if !ctx.input_connected() {
        return false;
    }
    let id = *next_id;
    *next_id = next_id.wrapping_add(1).max(1);
    let offer = Message::PrintOffer {
        id,
        name: name.to_string(),
        size,
    };
    if !ctx.send_input_blocking(offer) {
        return false;
    }
    if !ctx.send_input_blocking(Message::FileStart {
        id,
        name: name.to_string(),
        size,
    }) {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        let _ = ctx.send_input_blocking(Message::FileCancel { id, reason: 1 });
        return false;
    };
    let mut buffer = vec![0u8; MAX_FILE_CHUNK];
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                let _ = ctx.send_input_blocking(Message::FileCancel { id, reason: 1 });
                return false;
            }
        };
        if !ctx.send_input_blocking(Message::FileChunk {
            id,
            data: buffer[..read].to_vec(),
        }) {
            let _ = ctx.send_input_blocking(Message::FileCancel { id, reason: 1 });
            return false;
        }
    }
    let sent = ctx.send_input_blocking(Message::FileEnd { id });
    if sent {
        ctx.log(format!(
            "Задание печати отправлено оператору: {name} ({})",
            human(size)
        ));
    }
    sent
}

fn human(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} МБ", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} КБ", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} Б")
    }
}

#[cfg(windows)]
fn run_powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW: без мигающей консоли.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("не удалось запустить PowerShell: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(stderr.trim().to_string())
    }
}

#[cfg(not(windows))]
fn run_powershell(_script: &str) -> Result<String, String> {
    Err("PowerShell доступен только на Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spool_dir_exists() {
        let dir = spool_dir();
        assert!(dir.exists(), "папка заданий печати должна создаваться");
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human(512), "512 Б");
        assert_eq!(human(2048), "2 КБ");
        assert_eq!(human(3 * 1024 * 1024), "3.0 МБ");
    }
}
