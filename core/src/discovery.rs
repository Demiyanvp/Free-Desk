//! Обнаружение компьютеров Free-Desk в локальной сети.
//!
//! Компьютер с включённым приёмом подключений раз в 3 секунды отправляет
//! UDP-пакет на широковещательный адрес `255.255.255.255:21118`:
//!
//! ```text
//! {"magic":"freodesk-lan","id":737430733,"name":"ПК-ДОМ","port":21115}
//! ```
//!
//! Клиент слушает этот порт несколько секунд и получает список компьютеров —
//! так не нужно вручную узнавать IP-адреса через `ipconfig`.
//! Пароли и PIN-коды в этих пакетах не передаются: только ID, имя и порт.

use serde_json::Value;
use std::time::Duration;
use tokio::net::UdpSocket;

/// Порт широковещательного обнаружения.
pub const DISCOVERY_PORT: u16 = 21118;

/// Метка, по которой отличаем пакеты Free-Desk от чужого трафика.
const MAGIC: &str = "freodesk-lan";

/// Компьютер, найденный в локальной сети.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanPeer {
    /// IP-адрес, с которого пришёл пакет.
    pub ip: String,
    /// 9-значный ID этого компьютера.
    pub id: u32,
    /// Имя компьютера.
    pub name: String,
    /// Порт прямых подключений (обычно 21115).
    pub port: u16,
}

impl LanPeer {
    /// Адрес для подключения в формате `IP:порт`.
    pub fn target(&self) -> String {
        format!("{}:{}", self.ip, self.port)
    }
}

/// Собрать текст широковещательного пакета.
pub fn payload(id: u32, name: &str, port: u16) -> String {
    serde_json::json!({
        "magic": MAGIC,
        "id": id,
        "name": name,
        "port": port,
    })
    .to_string()
}

/// Разобрать широковещательный пакет. `None` — это не наш пакет.
pub fn parse(bytes: &[u8], ip: &str) -> Option<LanPeer> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if value.get("magic").and_then(|m| m.as_str()) != Some(MAGIC) {
        return None;
    }
    let id = value.get("id").and_then(|v| v.as_u64())? as u32;
    if id < 100_000_000 {
        return None;
    }
    let name = value
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Компьютер")
        .to_string();
    let port = value.get("port").and_then(|v| v.as_u64()).unwrap_or(21115) as u16;
    Some(LanPeer {
        ip: ip.to_string(),
        id,
        name,
        port,
    })
}

/// Слушать локальную сеть и вернуть найденные компьютеры.
///
/// Возвращает ошибку, только если порт обнаружения занят: например,
/// на этом компьютере уже идёт поиск в другой копии Free-Desk.
pub async fn scan(duration: Duration) -> Result<Vec<LanPeer>, String> {
    let socket = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT))
        .await
        .map_err(|e| format!("порт {DISCOVERY_PORT} занят ({e})"))?;
    let _ = socket.set_broadcast(true);

    let deadline = tokio::time::Instant::now() + duration;
    let mut found: Vec<LanPeer> = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, socket.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                let ip = from.ip().to_string();
                if let Some(peer) = parse(&buf[..n], &ip) {
                    if !found.iter().any(|p| p.id == peer.id) {
                        found.push(peer);
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => break,
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_roundtrip() {
        let text = payload(737_430_733, "ПК-ДОМ", 21115);
        let peer = parse(text.as_bytes(), "192.168.1.37").expect("пакет должен разбираться");
        assert_eq!(peer.id, 737_430_733);
        assert_eq!(peer.name, "ПК-ДОМ");
        assert_eq!(peer.port, 21115);
        assert_eq!(peer.target(), "192.168.1.37:21115");
    }

    #[test]
    fn foreign_packet_is_ignored() {
        assert!(parse(b"{\"magic\":\"other\"}", "10.0.0.1").is_none());
        assert!(parse(b"not json", "10.0.0.1").is_none());
        assert!(parse(b"{\"magic\":\"freodesk-lan\",\"id\":5}", "10.0.0.1").is_none());
    }
}
