//! Пробитие NAT (UDP hole punching).
//!
//! Обе стороны одновременно шлют UDP-пакеты друг другу на известные
//! адреса (подсказанные rendezvous-сервером). Как только пакеты начинают
//! доходить, NAT-отображения открыты и сокет можно использовать для сессии.

use crate::protocol::{self, Message};
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// Пробить NAT до адреса `peer`. Возвращает подключённый UDP-сокет.
pub async fn punch_udp(peer: SocketAddr, session_id: u64) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    socket.connect(peer).await?;
    let body = protocol::encode(&Message::Punch { session_id, kind: 1 });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buf = [0u8; 2048];
    loop {
        let _ = socket.send(&body).await;
        match tokio::time::timeout(Duration::from_millis(250), socket.recv(&mut buf)).await {
            Ok(Ok(_)) => return Ok(socket),
            Ok(Err(_)) => {}
            Err(_) => {}
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "не удалось пробить NAT (тайм-аут 10 с)",
            ));
        }
    }
}
