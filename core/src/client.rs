//! Клиентская логика подключения (используется и в Windows-клиенте, и в Android-приложении).
//!
//! * [`Target::Lan`] — прямое TCP-подключение по IP-адресу без каких-либо серверов;
//! * [`Target::ById`] — поиск компьютера через свой сервер сигналинга
//!   и защищённое соединение через ретранслятор (сквозное шифрование).

use crate::net::Transport;
use crate::session::{self, HandshakeResult};
use crate::signaling::SignalingClient;
use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Адрес своего сервера сигналинга и ретрансляции.
#[derive(Debug, Clone)]
pub struct ServerAddr {
    pub host: String,
    pub signal_port: u16,
    pub relay_port: u16,
}

impl ServerAddr {
    pub fn new(host: impl Into<String>, signal_port: u16, relay_port: u16) -> Self {
        Self {
            host: host.into(),
            signal_port,
            relay_port,
        }
    }

    pub fn signal(&self) -> String {
        format!("{}:{}", self.host.trim(), self.signal_port)
    }

    pub fn relay(&self) -> String {
        format!("{}:{}", self.host.trim(), self.relay_port)
    }

    pub fn is_configured(&self) -> bool {
        !self.host.trim().is_empty()
    }
}

/// Куда подключаться.
#[derive(Debug, Clone)]
pub enum Target {
    /// Прямое подключение: `IP` или `IP:порт`.
    Lan(String),
    /// Подключение по 9-значному ID через сервер сигналинга.
    ById(u32),
}

/// Полный цикл подключения клиента: транспорт + рукопожатие с проверкой доступа.
pub async fn connect(
    target: &Target,
    server: &Option<ServerAddr>,
    client_id: u32,
    client_name: String,
    pin: Option<String>,
    default_lan_port: u16,
    on_status: &(dyn Fn(&str) + Send + Sync),
) -> Result<HandshakeResult, String> {
    let transport = match target {
        Target::Lan(addr) => {
            on_status(&format!("Прямое подключение к {addr}…"));
            connect_direct(addr, default_lan_port).await?
        }
        Target::ById(host_id) => {
            let srv = match server.as_ref() {
                Some(s) if s.is_configured() => s,
                _ => return Err(
                    "Для подключения по ID укажите адрес своего сервера сигналинга в настройках. \
                     В локальной сети подключайтесь по IP-адресу — это работает без сервера."
                        .to_string(),
                ),
            };
            on_status("Запрос через сервер…");
            negotiate(srv, *host_id, on_status).await?
        }
    };
    on_status("Рукопожатие и проверка доступа…");
    session::client_handshake(transport, client_id, client_name, pin)
        .await
        .map_err(|e| format!("{e}"))
}

/// Прямое TCP-подключение (локальная сеть).
pub async fn connect_direct(addr: &str, default_port: u16) -> Result<Transport, String> {
    let addr = addr.trim().to_string();
    let full = if addr.contains(':') {
        addr
    } else {
        format!("{addr}:{default_port}")
    };
    match tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(&full)).await {
        Ok(Ok(stream)) => {
            let _ = stream.set_nodelay(true);
            Ok(Transport::Tcp(stream))
        }
        Ok(Err(e)) => Err(format!("Не удалось подключиться к {full}: {e}")),
        Err(_) => Err(format!("Превышено время подключения к {full}")),
    }
}

/// Согласование через сервер сигналинга и соединение через ретранслятор.
pub async fn negotiate(
    server: &ServerAddr,
    host_id: u32,
    on_status: &(dyn Fn(&str) + Send + Sync),
) -> Result<Transport, String> {
    let mut client = SignalingClient::connect(&server.signal())
        .await
        .map_err(|e| format!("Сервер {} недоступен: {e}", server.signal()))?;

    // Временный ID для сигналинга, чтобы не конфликтовать
    // с собственной регистрацией этого компьютера как хоста.
    let ephemeral = 100_000_000u32 + (crate::crypto::random_nonce() as u32 % 900_000_000);
    let reg = client
        .register(ephemeral, "tcp")
        .await
        .map_err(|e| format!("Ошибка регистрации на сервере: {e}"))?;
    if reg.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err("Сервер отклонил регистрацию клиента".to_string());
    }

    let resp = client
        .request_connect(ephemeral, host_id, "tcp")
        .await
        .map_err(|e| format!("Ошибка запроса подключения: {e}"))?;
    if resp.get("type").and_then(|t| t.as_str()) == Some("error") {
        return Err(error_message(&resp, "компьютер недоступен"));
    }
    on_status("Ожидание подтверждения на удалённом компьютере…");

    let peer = tokio::time::timeout(Duration::from_secs(120), client.wait_incoming())
        .await
        .map_err(|_| "Удалённый компьютер не ответил вовремя".to_string())?
        .map_err(|e| format!("Соединение с сервером потеряно: {e}"))?;
    match peer.get("type").and_then(|t| t.as_str()) {
        Some("peer") => {
            if peer.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                return Err("Удалённый компьютер отклонил подключение".to_string());
            }
        }
        Some("error") => return Err(error_message(&peer, "ошибка сервера")),
        _ => return Err("Неожиданный ответ сервера".to_string()),
    }

    on_status("Установка защищённого соединения…");
    relay_connect(server, host_id).await
}

fn error_message(v: &Value, fallback: &str) -> String {
    format!(
        "Сервер: {}",
        v.get("message").and_then(|m| m.as_str()).unwrap_or(fallback)
    )
}

/// Прочитать одну JSON-строку, не «съедая» следующие за ней байты сессии.
///
/// Чтение идёт по одному байту: буферизация с опережением здесь недопустима,
/// так как сразу после строки начинается бинарный поток.
pub async fn read_line_raw(stream: &mut TcpStream, limit: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(120), stream.read(&mut byte))
            .await
            .map_err(|_| "Сервер не ответил вовремя".to_string())?
            .map_err(|e| format!("Ошибка чтения ответа сервера: {e}"))?;
        if n == 0 {
            return Err("Сервер закрыл соединение".to_string());
        }
        if byte[0] == b'\n' {
            break;
        }
        buf.push(byte[0]);
        if buf.len() > limit {
            return Err("Некорректный ответ сервера".to_string());
        }
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

/// Подключиться к порту ретрансляции и дождаться пары с хостом.
pub async fn relay_connect(server: &ServerAddr, host_id: u32) -> Result<Transport, String> {
    let mut stream = TcpStream::connect(server.relay())
        .await
        .map_err(|e| format!("Не удалось подключиться к серверу ретрансляции: {e}"))?;
    let _ = stream.set_nodelay(true);
    let line = serde_json::json!({"type": "relay_connect", "target": host_id}).to_string() + "\n";
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("Ошибка запроса ретрансляции: {e}"))?;

    let text = read_line_raw(&mut stream, 4096).await?;
    if !text.contains("paired") {
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(|s| s.to_string()))
            .unwrap_or(text);
        return Err(format!("Ретрансляция недоступна: {msg}"));
    }
    Ok(Transport::Tcp(stream))
}

/// Подключиться к порту ретрансляции как хост и дождаться клиента.
pub async fn relay_accept(server: &ServerAddr, host_id: u32) -> Result<Transport, String> {
    let mut stream = TcpStream::connect(server.relay())
        .await
        .map_err(|e| format!("Не удалось подключиться к серверу ретрансляции: {e}"))?;
    let _ = stream.set_nodelay(true);
    let line = serde_json::json!({"type": "relay_host", "id": host_id}).to_string() + "\n";
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("Ошибка запроса ретрансляции: {e}"))?;

    let text = tokio::time::timeout(Duration::from_secs(300), read_line_raw(&mut stream, 4096))
        .await
        .map_err(|_| "Клиент не подключился вовремя".to_string())??;
    if !text.contains("paired") {
        return Err(format!("Ретрансляция недоступна: {}", text.trim()));
    }
    Ok(Transport::Tcp(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_addr_format() {
        let s = ServerAddr::new("example.com", 21116, 21117);
        assert_eq!(s.signal(), "example.com:21116");
        assert_eq!(s.relay(), "example.com:21117");
        assert!(s.is_configured());
        assert!(!ServerAddr::new("  ", 1, 2).is_configured());
    }

    #[tokio::test]
    async fn direct_connect_to_closed_port_fails() {
        let res = connect_direct("127.0.0.1:1", 1).await;
        assert!(res.is_err());
    }
}
