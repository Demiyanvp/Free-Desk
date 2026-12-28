//! Free-Desk — бесплатный удалённый рабочий стол (портативная версия для Windows).
//!
//! Запуск: просто откройте `remote-desktop-portable.exe`. Установка не требуется,
//! права администратора не нужны (кроме случаев, когда нужно управлять окнами UAC).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audit;
mod audio;
mod capture;
mod client;
mod config;
mod devices;
mod ctx;
mod files;
mod history;
mod hotkeys;
mod host;
mod input;
mod overlay;
mod owner;
mod printing;

use std::sync::Arc;

/// Записывать внутренние ошибки (паники) в файл рядом с программой.
///
/// Сборка для Windows запускается без консоли, поэтому без этого хука
/// сообщение о панике фоновой задачи просто исчезало бы.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write;
        let text = format!("{info}");
        eprintln!("Внутренняя ошибка Free-Desk: {text}");
        let path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("freodesk-panic.log")))
            .unwrap_or_else(|| std::path::PathBuf::from("freodesk-panic.log"));
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "[{ms}] {text}");
        }
    }));
}

fn main() -> eframe::Result<()> {
    install_panic_hook();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cfg = config::load();
    // Журнал событий: JSONL рядом с настройками программы.
    if cfg.audit_enabled {
        audit::init(
            config::app_dir(),
            cfg.audit_max_mb.max(1) * 1024 * 1024,
            cfg.audit_retention_days,
        );
    }
    // Реестр устройств и политика условного доступа.
    devices::load();
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("не удалось создать среду выполнения"),
    );
    let ctx = ctx::Ctx::new(cfg);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Free-Desk — удалённый рабочий стол")
            .with_inner_size([900.0, 660.0])
            .with_min_inner_size([760.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Free-Desk",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, ctx, rt)))),
    )
}
