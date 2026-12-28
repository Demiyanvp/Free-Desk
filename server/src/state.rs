//! Состояние сервера: зарегистрированные клиенты сигналинга и
//! ожидающие пары для ретрансляции.

use serde_json::Value;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Mutex};

/// Зарегистрированный участник сигналинга.
pub struct Peer {
    pub tx: mpsc::Sender<Value>,
    pub observed: SocketAddr,
    pub nat: String,
    pub last_seen: Instant,
}

/// Хост, ожидающий пару для ретрансляции.
pub type RelayWaiter = oneshot::Sender<TcpStream>;

#[derive(Default)]
pub struct State {
    peers: Mutex<HashMap<u32, Peer>>,
    relay_waiters: Mutex<HashMap<u32, Vec<RelayWaiter>>>,
    /// Роль SSO по ID устройства: `sub` и роль, ничего больше.
    roles: Mutex<HashMap<u32, (String, String)>>,
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    /// Запомнить результат проверки SSO для устройства.
    pub async fn set_sso(&self, id: u32, sub: String, role: String) {
        self.roles.lock().await.insert(id, (sub, role));
    }

    /// Роль SSO устройства (`viewer` / `operator` / `admin`), если проверка была.
    pub async fn sso_role(&self, id: u32) -> Option<String> {
        self.roles
            .lock()
            .await
            .get(&id)
            .map(|(_, role)| role.clone())
    }

    pub async fn register(
        &self,
        id: u32,
        tx: mpsc::Sender<Value>,
        observed: SocketAddr,
        nat: String,
    ) {
        let mut peers = self.peers.lock().await;
        peers.insert(
            id,
            Peer {
                tx,
                observed,
                nat,
                last_seen: Instant::now(),
            },
        );
    }

    pub async fn unregister(&self, id: u32, tx: &mpsc::Sender<Value>) {
        let mut peers = self.peers.lock().await;
        // Удаляем только если это тот же самый канал (не перезаписали более новым).
        if let Some(p) = peers.get(&id) {
            if p.tx.same_channel(tx) {
                peers.remove(&id);
            }
        }
    }

    pub async fn get(&self, id: u32) -> Option<(mpsc::Sender<Value>, SocketAddr, String)> {
        let peers = self.peers.lock().await;
        peers
            .get(&id)
            .map(|p| (p.tx.clone(), p.observed, p.nat.clone()))
    }

    pub async fn touch(&self, id: u32) {
        let mut peers = self.peers.lock().await;
        if let Some(p) = peers.get_mut(&id) {
            p.last_seen = Instant::now();
        }
    }

    /// Удалить «мёртвых» участников, которые давно не отвечали.
    pub async fn cleanup(&self, ttl: Duration) {
        let mut peers = self.peers.lock().await;
        peers.retain(|_, p| p.last_seen.elapsed() < ttl && !p.tx.is_closed());
    }

    pub async fn count(&self) -> usize {
        self.peers.lock().await.len()
    }

    /// Хост встал в очередь на ретрансляцию.
    pub async fn add_relay_waiter(&self, id: u32, tx: RelayWaiter) {
        let mut w = self.relay_waiters.lock().await;
        w.entry(id).or_default().push(tx);
    }

    /// Забрать ожидающего хоста (если есть).
    pub async fn take_relay_waiter(&self, id: u32) -> Option<RelayWaiter> {
        let mut w = self.relay_waiters.lock().await;
        let list = w.get_mut(&id)?;
        while let Some(tx) = list.pop() {
            if !tx.is_closed() {
                return Some(tx);
            }
        }
        None
    }

    pub async fn drop_relay_waiter(&self, id: u32) {
        // Пустая запись не мешает, но почистим для аккуратности.
        let mut w = self.relay_waiters.lock().await;
        if let Some(list) = w.get(&id) {
            if list.is_empty() {
                w.remove(&id);
            }
        }
    }
}
