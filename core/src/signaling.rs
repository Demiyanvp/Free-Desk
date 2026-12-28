//! Клиент rendezvous-сервера: обмен JSON-сообщениями по TCP.
//! Сервер только знакомит стороны и подсказывает адреса —
//! сама сессия идёт напрямую P2P (или через ретрансляцию, если P2P не удался).

use serde_json::{json, Value};
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

pub struct SignalingClient {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl SignalingClient {
    pub async fn connect(addr: &str) -> io::Result<Self> {
        let stream = TcpStream::connect(addr).await?;
        let _ = stream.set_nodelay(true);
        let (read_half, write_half) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(read_half),
            writer: write_half,
        })
    }

    async fn send_json(&mut self, v: &Value) -> io::Result<()> {
        let mut line = serde_json::to_string(v)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await
    }

    async fn recv_json(&mut self) -> io::Result<Value> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "соединение с сервером закрыто",
            ));
        }
        serde_json::from_str(line.trim())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Зарегистрироваться на сервере под своим ID.
    /// Ответ: `{"type":"registered","ok":true,"observed":"1.2.3.4:5678"}`.
    ///
    /// `sso` — токен OpenID Connect (необязательно): сервер проверит его у
    /// провайдера и вернёт роль в ответе (`role`: `viewer` / `operator` / `admin`).
    pub async fn register(&mut self, id: u32, nat: &str, sso: Option<&str>) -> io::Result<Value> {
        let token = sso.map(|t| t.trim()).unwrap_or("");
        let message = if token.is_empty() {
            json!({"type": "register", "id": id, "nat": nat})
        } else {
            json!({"type": "register", "id": id, "nat": nat, "sso": token})
        };
        self.send_json(&message).await?;
        self.recv_json().await
    }

    /// Запросить подключение к хосту `target`.
    /// Ответ: `{"type":"peer_ready", ...}` или `{"type":"error", ...}`.
    pub async fn request_connect(&mut self, from: u32, target: u32, nat: &str) -> io::Result<Value> {
        self.send_json(&json!({"type": "connect", "from": from, "target": target, "nat": nat}))
            .await?;
        self.recv_json().await
    }

    /// Дождаться входящего запроса (сторона хоста).
    pub async fn wait_incoming(&mut self) -> io::Result<Value> {
        self.recv_json().await
    }

    /// Ответить на входящий запрос.
    pub async fn respond(&mut self, from: u32, accept: bool, addr: &str, nat: &str) -> io::Result<()> {
        let t = if accept { "accept" } else { "reject" };
        self.send_json(&json!({"type": t, "from": from, "addr": addr, "nat": nat}))
            .await
    }

    pub async fn ping(&mut self) -> io::Result<()> {
        self.send_json(&json!({"type": "ping"})).await
    }
}
