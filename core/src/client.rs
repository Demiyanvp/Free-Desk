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
    sso_token: Option<&str>,
) -> Result<HandshakeResult, String> {
    match target {
        Target::Lan(addr) => {
            connect_lan(
                addr,
                default_lan_port,
                client_id,
                client_name,
                pin,
                on_status,
            )
            .await
        }
        Target::ById(host_id) => {
            let srv = match server.as_ref() {
                Some(s) if s.is_configured() => s,
                _ => {
                    return Err(
                        "Для подключения по ID укажите адрес своего сервера сигналинга в настройках. \
                         В локальной сети подключайтесь по IP-адресу — это работает без сервера."
                            .to_string(),
                    )
                }
            };
            on_status("Запрос через сервер…");
            let transport = negotiate_sso(srv, *host_id, on_status, sso_token).await?;
            on_status("Рукопожатие и проверка доступа…");
            session::client_handshake(transport, client_id, client_name, pin)
                .await
                .map_err(|e| explain(e, &format!("сервер {}", srv.signal())))
        }
    }
}

/// Прямое подключение по IP с несколькими попытками.
///
/// Windows и антивирусы иногда рвут первое соединение «на ровном месте»,
/// поэтому обрыв на этапе рукопожатия повторяем — обычно вторая попытка проходит.
async fn connect_lan(
    addr: &str,
    default_lan_port: u16,
    client_id: u32,
    client_name: String,
    pin: Option<String>,
    on_status: &(dyn Fn(&str) + Send + Sync),
) -> Result<HandshakeResult, String> {
    const ATTEMPTS: u32 = 3;
    let mut last = String::new();
    for attempt in 1..=ATTEMPTS {
        on_status(&format!(
            "Прямое подключение к {addr} (попытка {attempt} из {ATTEMPTS})…"
        ));
        let transport = connect_direct(addr, default_lan_port).await?;
        on_status("Рукопожатие и проверка доступа…");
        match session::client_handshake(
            transport,
            client_id,
            client_name.clone(),
            pin.clone(),
        )
        .await
        {
            Ok(hs) => return Ok(hs),
            Err(e) => {
                let retryable = matches!(&e, session::SessionError::Io(io) if is_broken(&io.kind()));
                last = explain(e, addr);
                if !retryable || attempt == ATTEMPTS {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(600)).await;
            }
        }
    }
    Err(last)
}

/// Обрыв, который имеет смысл повторить.
fn is_broken(kind: &std::io::ErrorKind) -> bool {
    use std::io::ErrorKind;
    matches!(
        kind,
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
    )
}

/// Понятное объяснение сетевой ошибки вместо технического «early eof».
fn explain(e: session::SessionError, target: &str) -> String {
    use std::io::ErrorKind;
    match e {
        session::SessionError::Io(ref io) => match io.kind() {
            ErrorKind::UnexpectedEof => format!(
                "{target} принял подключение, но сразу закрыл его, так и не начав сеанс.\n\
                 Что проверить на том компьютере:\n\
                 • Free-Desk запущен и вкладка «Главная» показывает «Готов к подключениям» \
                 (кнопка «Остановить приём подключений» не нажата);\n\
                 • в его журнале есть строка «Прямые подключения по локальной сети: порт …»; \
                 если её нет — порт занят другой программой или второй копией Free-Desk;\n\
                 • на обеих сторонах одна и та же версия Free-Desk;\n\
                 • введён IP-адрес именно того компьютера, а не роутера.\
                 Если соединение дошло до адресата, там в журнале появится строка \
                 «Входящее подключение с …»."
            ),
            ErrorKind::ConnectionReset => format!(
                "{target} сбросил соединение. Проверьте, что компьютер доступен по сети \
                 (ping {target}) и что брандмауэр Windows не блокирует порт."
            ),
            ErrorKind::ConnectionRefused => format!(
                "{target} отклонил подключение: на этом порту никто не слушает. \
                 Запущен ли там Free-Desk и открыт ли порт 21115 в брандмауэре Windows?"
            ),
            ErrorKind::TimedOut => format!(
                "{target} не ответил вовремя: компьютер выключен, недоступен по сети \
                 или блокирует подключение."
            ),
            _ => format!("Ошибка сети при подключении к {target}: {io}"),
        },
        other => format!("{other}"),
    }
}

/// Быстрая проверка доступности адреса (кнопка «Проверить адрес»).
pub async fn check_port(addr: &str, default_port: u16) -> String {
    let full = with_port(addr, default_port);
    match tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(&full)).await {
        Ok(Ok(_)) => format!(
            "Порт {full} открыт, соединение устанавливается. Если сеанс всё равно не начинается — \
             туннель ведёт не на порт Free-Desk, на той стороне выключен приём подключений \
             или версии Free-Desk различаются."
        ),
        Ok(Err(e)) => {
            let host = full.rsplit_once(':').map(|(h, _)| h).unwrap_or("");
            if host == "127.0.0.1" || host == "localhost" {
                format!(
                    "На этом компьютере порт {full} закрыт ({e}): туннель не запущен, \
                     проброшен другой порт или Free-Desk на удалённом компьютере не слушает \
                     тот порт, который вы пробрасываете."
                )
            } else {
                format!(
                    "Порт {full} закрыт: подключение отклонено ({e}). Free-Desk на том компьютере \
                     не запущен или брандмауэр блокирует порт."
                )
            }
        }
        Err(_) => format!(
            "Порт {full} не отвечает за 4 секунды: компьютер выключен, не в сети \
             или трафик блокируется."
        ),
    }
}

/// Добавить порт по умолчанию, если адрес указан без него.
fn with_port(addr: &str, default_port: u16) -> String {
    let a = addr.trim();
    if a.contains(':') {
        a.to_string()
    } else {
        format!("{a}:{default_port}")
    }
}

/// Прямое TCP-подключение (локальная сеть).
pub async fn connect_direct(addr: &str, default_port: u16) -> Result<Transport, String> {
    let full = with_port(addr, default_port);
    match tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(&full)).await {
        Ok(Ok(stream)) => {
            let _ = stream.set_nodelay(true);
            Ok(Transport::Tcp(stream))
        }
        Ok(Err(e)) => Err(format!("Не удалось подключиться к {full}: {e}")),
        Err(_) => Err(format!(
            "Превышено время подключения к {full}: компьютер не отвечает за 8 секунд.\n\
             Пакеты до него не доходят. Что проверить:\n\
             • это локальная сеть? Компьютер включён и в той же сети — попробуйте ping;\n\
             • IP-адрес верный (на том компьютере команда ipconfig или кнопка «Найти в сети»);\n\
             • брандмауэр или антивирус молча отбрасывает подключения — добавьте правило \
             для Free-Desk на принимающем компьютере;\n\
             • устройства не в разных подсетях и к сети не подключён VPN;\n\
             • это подключение через интернет? Адреса вида 192.168.x.x работают только внутри \
             локальной сети. Через туннель (Porthole, Tailscale, SSH) подключайтесь к \
             127.0.0.1:порт — тому порту, который проброшен на вашем компьютере."
        )),
    }
}

/// Согласование через сервер сигналинга и соединение через ретранслятор.
pub async fn negotiate(
    server: &ServerAddr,
    host_id: u32,
    on_status: &(dyn Fn(&str) + Send + Sync),
) -> Result<Transport, String> {
    negotiate_sso(server, host_id, on_status, None).await
}

/// То же, но с токеном SSO: сервер проверит его и вернёт роль.
pub async fn negotiate_sso(
    server: &ServerAddr,
    host_id: u32,
    on_status: &(dyn Fn(&str) + Send + Sync),
    sso_token: Option<&str>,
) -> Result<Transport, String> {
    let mut client = SignalingClient::connect(&server.signal())
        .await
        .map_err(|e| format!("Сервер {} недоступен: {e}", server.signal()))?;

    // Временный ID для сигналинга, чтобы не конфликтовать
    // с собственной регистрацией этого компьютера как хоста.
    let ephemeral = 100_000_000u32 + (crate::crypto::random_nonce() as u32 % 900_000_000);
    let reg = client
        .register(ephemeral, "tcp", sso_token)
        .await
        .map_err(|e| format!("Ошибка регистрации на сервере: {e}"))?;
    if reg.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let note = reg
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("Сервер отклонил регистрацию клиента");
        return Err(note.to_string());
    }
    if let Some(role) = reg.get("role").and_then(|r| r.as_str()) {
        if sso_token.is_some() {
            on_status(&format!("SSO: роль {role}"));
        }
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

    #[test]
    fn port_is_added_when_missing() {
        assert_eq!(with_port("192.168.1.10", 21115), "192.168.1.10:21115");
        assert_eq!(with_port(" 192.168.1.10:5000 ", 21115), "192.168.1.10:5000");
    }

    #[tokio::test]
    async fn direct_connect_to_closed_port_fails() {
        let res = connect_direct("127.0.0.1:1", 1).await;
        assert!(res.is_err());
    }
}
