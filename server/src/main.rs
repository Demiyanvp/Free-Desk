//! Free-Desk: лёгкий сервер сигналинга (rendezvous) и ретрансляции.
//!
//! Запуск:
//! ```text
//! freodesk-server                 # порты 21116 (сигналинг) и 21117 (ретрансляция)
//! freodesk-server 21116 21117     # явные порты
//! FREODESK_BIND=127.0.0.1 freodesk-server
//! ```
//! Сервер не требует базы данных, аккаунтов и не хранит историю подключений.

mod relay;
mod signaling;
mod sso;
mod state;

use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Free-Desk сервер сигналинга и ретрансляции");
        println!("Использование: freodesk-server [ПОРТ_СИГНАЛИНГА] [ПОРТ_РЕТРАНСЛЯЦИИ]");
        println!("Переменные окружения:");
        println!("  FREODESK_BIND — адрес привязки (по умолчанию 0.0.0.0)");
        return Ok(());
    }
    let signal_port: u16 = args
        .first()
        .and_then(|s| s.parse().ok())
        .unwrap_or(21116);
    let relay_port: u16 = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(21117);
    let bind = std::env::var("FREODESK_BIND").unwrap_or_else(|_| "0.0.0.0".to_string());

    let state = Arc::new(state::State::new());
    // SSO (необязательно): настройки из server.json и переменных окружения.
    let sso_cfg = sso::SsoConfig::load();
    if sso_cfg.enabled {
        println!(
            " SSO включено: userinfo {}, токен {}",
            sso_cfg.userinfo_url,
            if sso_cfg.require {
                "обязателен"
            } else {
                "необязателен"
            }
        );
    }
    let sso = Arc::new(sso::Sso::new(sso_cfg));

    let signal_listener = TcpListener::bind(format!("{bind}:{signal_port}")).await?;
    let relay_listener = TcpListener::bind(format!("{bind}:{relay_port}")).await?;

    println!("==============================================");
    println!(" Free-Desk сервер сигналинга и ретрансляции");
    println!(" Сигналинг:    {bind}:{signal_port}");
    println!(" Ретрансляция: {bind}:{relay_port}");
    println!(" Открыты порты должны быть доступны извне.");
    println!(" Остановить: Ctrl+C");
    println!("==============================================");

    tokio::spawn(signaling::cleanup_loop(state.clone()));

    let st_signal = state.clone();
    let sso_signal = sso.clone();
    tokio::spawn(async move {
        loop {
            match signal_listener.accept().await {
                Ok((stream, addr)) => {
                    let st = st_signal.clone();
                    let sso = sso_signal.clone();
                    tokio::spawn(async move {
                        signaling::handle_connection(stream, addr, st, sso).await;
                    });
                }
                Err(e) => {
                    tracing::warn!("ошибка приёма сигналинга: {}", e);
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            }
        }
    });

    loop {
        match relay_listener.accept().await {
            Ok((stream, addr)) => {
                let st = state.clone();
                tokio::spawn(async move {
                    relay::handle_connection(stream, addr, st).await;
                });
            }
            Err(e) => {
                tracing::warn!("ошибка приёма ретрансляции: {}", e);
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}
