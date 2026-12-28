//! Free-Desk — бесплатный удалённый рабочий стол (портативная версия для Windows).
//!
//! Запуск: просто откройте `remote-desktop-portable.exe`. Установка не требуется,
//! права администратора не нужны (кроме случаев, когда нужно управлять окнами UAC).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod capture;
mod client;
mod config;
mod ctx;
mod host;
mod input;
mod owner;

use std::sync::Arc;

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cfg = config::load();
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
