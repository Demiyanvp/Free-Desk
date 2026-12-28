//! Ретрансляция TCP: используется, когда пробить NAT не удалось.
//!
//! Хост подключается к порту ретрансляции и присылает первую строку
//! `{"type":"relay_host","id":N}`. Клиент подключается и присылает
//! `{"type":"relay_connect","target":N}`.
//!
//! После запроса обе стороны читают РОВНО ОДНУ строку ответа:
//! * `{"type":"paired"}` — пара найдена, далее идут «сырые» байты сессии;
//! * `{"type":"error","message":"..."}` — пары нет, соединение закрывается.
//!
//! Содержимое сессии зашифровано сквозным шифрованием Free-Desk —
//! сервер его не читает и не может расшифровать.

use crate::state::State;
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

const MAX_LINE: usize = 4096;

/// Прочитать одну строку с байтовым чтением «по одному»,
/// чтобы не «съесть» следующие за строкой байты сессии.
async fn read_line(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte).await {
            Ok(0) => return None,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                buf.push(byte[0]);
                if buf.len() > MAX_LINE {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    String::from_utf8(buf).ok()
}

pub async fn handle_connection(mut stream: TcpStream, peer_addr: SocketAddr, state: Arc<State>) {
    let _ = stream.set_nodelay(true);
    let line = match tokio::time::timeout(Duration::from_secs(15), read_line(&mut stream)).await {
        Ok(Some(l)) => l,
        _ => return,
    };
    let v: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(_) => return,
    };
    let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");

    match kind {
        "relay_host" => {
            let id = v.get("id").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
            if id == 0 {
                return;
            }
            let (tx, rx) = oneshot::channel::<TcpStream>();
            state.add_relay_waiter(id, tx).await;
            tracing::info!("ID {} ждёт пару для ретрансляции", id);
            match tokio::time::timeout(Duration::from_secs(300), rx).await {
                Ok(Ok(mut client)) => {
                    if stream
                        .write_all(b"{\"type\":\"paired\"}\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let _ = stream.flush().await;
                    tracing::info!("ретрансляция: ID {} <-> {}", id, peer_addr);
                    match tokio::io::copy_bidirectional(&mut stream, &mut client).await {
                        Ok((a, b)) => tracing::info!(
                            "ретрансляция ID {} завершена ({} / {} байт)",
                            id,
                            a,
                            b
                        ),
                        Err(e) => tracing::debug!("ретрансляция ID {}: {}", id, e),
                    }
                }
                _ => {
                    state.drop_relay_waiter(id).await;
                    tracing::info!("ID {} не нашёл пару для ретрансляции", id);
                }
            }
        }
        "relay_connect" => {
            let target = v.get("target").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
            if target == 0 {
                return;
            }
            // Ждём, пока хост встанет в очередь (до 20 секунд).
            let mut waiter = None;
            for _ in 0..80 {
                if let Some(w) = state.take_relay_waiter(target).await {
                    waiter = Some(w);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            match waiter {
                Some(tx) => {
                    if stream
                        .write_all(b"{\"type\":\"paired\"}\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let _ = stream.flush().await;
                    let _ = tx.send(stream);
                }
                None => {
                    let _ = stream
                        .write_all(
                            "{\"type\":\"error\",\"message\":\"компьютер не в сети\"}\n".as_bytes(),
                        )
                        .await;
                    let _ = stream.flush().await;
                }
            }
        }
        _ => {
            let _ = stream
                .write_all(
                    "{\"type\":\"error\",\"message\":\"неверный запрос ретрансляции\"}\n"
                        .as_bytes(),
                )
                .await;
            let _ = stream.flush().await;
        }
    }
}
