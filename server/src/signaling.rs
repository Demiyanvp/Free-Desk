//! Обработка сигнального соединения (JSON-строки по TCP).
//!
//! Протокол обмена (каждая строка — отдельный JSON-объект):
//! * `{"type":"register","id":N,"nat":"..."}` → `{"type":"registered","ok":true,"observed":"ip:port"}`
//! * `{"type":"connect","from":A,"target":B,"nat":"..."}` → клиенту `{"type":"ringing"}`,
//!   хосту `{"type":"incoming","from":A,"addr":"ip:port","nat":"..."}`
//! * хост: `{"type":"accept","from":A,"addr":"ip:port","nat":"..."}` →
//!   клиенту `{"type":"peer","ok":true,"addr":"ip:port","nat":"..."}`
//! * хост: `{"type":"reject","from":A}` → клиенту `{"type":"peer","ok":false}`
//! * `{"type":"ping"}` → `{"type":"pong"}`

use crate::sso::{Role, Sso};
use crate::state::State;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub async fn handle_connection(
    stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<State>,
    sso: Arc<Sso>,
) {
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let (tx, mut rx) = mpsc::channel::<Value>(256);

    // Задача записи: сериализует исходящие сообщения.
    let writer = tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            let mut line = v.to_string();
            line.push('\n');
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if write_half.flush().await.is_err() {
                break;
            }
        }
    });

    let mut lines = BufReader::new(read_half).lines();
    let mut my_id: Option<u32> = None;

    loop {
        let line = match tokio::time::timeout(Duration::from_secs(120), lines.next_line()).await {
            Ok(Ok(Some(l))) => l,
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) => break, // тайм-аут: молча закрываем
        };
        let v: Value = match serde_json::from_str(line.trim()) {
            Ok(v) => v,
            Err(_) => {
                let _ = tx.send(json!({"type":"error","message":"некорректный JSON"})).await;
                continue;
            }
        };

        let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match kind {
            "register" => {
                let id = match v.get("id").and_then(|i| i.as_u64()) {
                    Some(i) if (100_000_000..=999_999_999).contains(&i) => i as u32,
                    _ => {
                        let _ = tx
                            .send(json!({"type":"error","message":"неверный ID"}))
                            .await;
                        continue;
                    }
                };
                let nat = v
                    .get("nat")
                    .and_then(|n| n.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                // SSO: токен приходит вместе с регистрацией (необязательное поле).
                let token = v
                    .get("sso")
                    .and_then(|t| t.as_str())
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty());
                let mut role = Role::Viewer;
                let mut sso_note = String::new();
                if sso.cfg().enabled {
                    match token.as_deref() {
                        Some(token) => match sso.verify(token).await {
                            Ok(user) => {
                                role = user.role;
                                state
                                    .set_sso(id, user.sub.clone(), user.role.code().to_string())
                                    .await;
                                tracing::info!(
                                    "SSO: {} ({}) — роль {}",
                                    user.email,
                                    user.sub,
                                    user.role.code()
                                );
                            }
                            Err(e) => {
                                tracing::warn!("SSO: токен отклонён: {e}");
                                sso_note = e;
                            }
                        },
                        None => {
                            sso_note = "токен SSO не передан".to_string();
                        }
                    }
                    if sso.required() && !sso_note.is_empty() {
                        // SSO не заменяет PIN, но при require = true без токена
                        // устройство не регистрируется вовсе.
                        let _ = tx
                            .send(json!({
                                "type": "registered",
                                "ok": false,
                                "message": format!("требуется вход через SSO: {sso_note}")
                            }))
                            .await;
                        continue;
                    }
                }
                my_id = Some(id);
                state.register(id, tx.clone(), peer_addr, nat).await;
                tracing::info!("зарегистрирован ID {} с {}", id, peer_addr);
                let _ = tx
                    .send(json!({
                        "type": "registered",
                        "ok": true,
                        "observed": peer_addr.to_string(),
                        "sso": sso.cfg().enabled,
                        "role": role.code(),
                        "sso_note": sso_note
                    }))
                    .await;
            }
            "connect" => {
                let from = v.get("from").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
                let target = v.get("target").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
                let nat = v
                    .get("nat")
                    .and_then(|n| n.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                match state.get(target).await {
                    Some((host_tx, _, _)) => {
                        // Сообщаем хосту адрес, который сервер видит у клиента.
                        let role = state.sso_role(from).await;
                        let delivered = host_tx
                            .send(json!({
                                "type": "incoming",
                                "from": from,
                                "addr": peer_addr.to_string(),
                                "nat": nat,
                                "role": role
                            }))
                            .await
                            .is_ok();
                        if delivered {
                            tracing::info!("{} запрашивает подключение к {}", from, target);
                            let _ = tx.send(json!({"type":"ringing"})).await;
                        } else {
                            let _ = tx
                                .send(json!({"type":"error","message":"хост недоступен"}))
                                .await;
                        }
                    }
                    None => {
                        let _ = tx
                            .send(json!({
                                "type":"error",
                                "message":"компьютер с таким ID не в сети"
                            }))
                            .await;
                    }
                }
            }
            "accept" => {
                let from = v.get("from").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
                let addr = v.get("addr").and_then(|a| a.as_str()).unwrap_or("").to_string();
                let nat = v
                    .get("nat")
                    .and_then(|n| n.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                if let Some((client_tx, _, _)) = state.get(from).await {
                    let host_role = match my_id {
                        Some(id) => state.sso_role(id).await,
                        None => None,
                    };
                    let _ = client_tx
                        .send(json!({
                            "type":"peer","ok":true,"addr":addr,"nat":nat,"role":host_role
                        }))
                        .await;
                }
            }
            "reject" => {
                let from = v.get("from").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
                if let Some((client_tx, _, _)) = state.get(from).await {
                    let _ = client_tx
                        .send(json!({"type":"peer","ok":false,"reason":"отклонено"}))
                        .await;
                }
            }
            "ping" => {
                if let Some(id) = my_id {
                    state.touch(id).await;
                }
                let _ = tx.send(json!({"type":"pong"})).await;
            }
            _ => {
                let _ = tx
                    .send(json!({"type":"error","message":"неизвестный тип сообщения"}))
                    .await;
            }
        }
    }

    if let Some(id) = my_id {
        state.unregister(id, &tx).await;
        tracing::info!("отключён ID {}", id);
    }
    writer.abort();
}

/// Периодическая очистка «мёртвых» записей.
pub async fn cleanup_loop(state: Arc<State>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        state.cleanup(Duration::from_secs(300)).await;
        tracing::debug!("в сети {} участников", state.count().await);
    }
}
