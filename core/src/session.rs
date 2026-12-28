//! Рукопожатие сессии: обмен ключами, авторизация (PIN или подтверждение),
//! вывод ключа шифрования. См. `docs/PROTOCOL.md`.

use crate::crypto::{self, Cipher};
use crate::net::{SecureChannel, Transport};
use crate::protocol::{self, AuthMode, Message};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("ошибка сети: {0}")]
    Io(#[from] std::io::Error),
    #[error("ошибка протокола: {0}")]
    Protocol(#[from] protocol::ProtocolError),
    #[error("ошибка шифрования: {0}")]
    Crypto(#[from] crypto::CryptoError),
    #[error("превышено время ожидания рукопожатия")]
    Timeout,
    #[error("подключение отклонено: {0}")]
    Rejected(String),
    #[error("неожиданное сообщение: {0}")]
    Unexpected(String),
}

impl SessionError {
    /// Ошибку можно не считать сбоем: собеседник прислал кадр неизвестного типа.
    pub fn is_ignorable(&self) -> bool {
        matches!(self, Self::Protocol(e) if e.is_ignorable())
    }
}

/// Запрос на подтверждение подключения, показываемый владельцу ПК.
pub struct ApprovalRequest {
    pub client_name: String,
    pub client_id: u32,
    pub respond: oneshot::Sender<bool>,
}

/// Подключающееся устройство: ID и имя, которые прислал клиент.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    pub id: u32,
    pub name: String,
    /// ОС клиента.
    pub os: String,
    /// Версия клиента.
    pub version: String,
}

/// Место, куда рукопожатие складывает сведения о клиенте.
///
/// Нужно, чтобы хост мог записать в историю подключений, кто именно подключался,
/// даже если сеанс в итоге не состоялся (неверный PIN, отказ владельца).
pub type SeenPeer = std::sync::Arc<std::sync::Mutex<Option<PeerIdentity>>>;

/// Создать пустое «место» для сведений о клиенте.
pub fn seen_slot() -> SeenPeer {
    std::sync::Arc::new(std::sync::Mutex::new(None))
}

pub struct HandshakeResult {
    pub channel: SecureChannel,
    pub peer_id: u32,
    pub peer_name: String,
    /// ОС, которую сообщил клиент (пусто — старая версия).
    pub peer_os: String,
    /// Версия клиента (пусто — старая версия).
    pub peer_version: String,
    pub session_id: u64,
    pub screen_size: Option<(u32, u32)>,
}

/// Имя ОС этого устройства для рукопожатия.
pub fn client_os() -> String {
    let os = std::env::consts::OS;
    if os.is_empty() {
        "unknown".to_string()
    } else {
        os.to_string()
    }
}

async fn with_timeout<T>(
    fut: impl std::future::Future<Output = Result<T, SessionError>>,
) -> Result<T, SessionError> {
    tokio::time::timeout(Duration::from_secs(30), fut)
        .await
        .map_err(|_| SessionError::Timeout)?
}

/// Рукопожатие на стороне хоста (владельца ПК).
///
/// - `pin` — постоянный PIN-код (если режим Pin);
/// - `skip_approval` — подтверждение уже получено на уровне сигналинга;
/// - `trusted_ids` — доверенные устройства: подключаются без подтверждения владельца;
/// - `seen` — сюда записывается ID и имя клиента (для истории подключений);
/// - `approvals` — канал запросов на подтверждение для интерфейса.
#[allow(clippy::too_many_arguments)]
pub async fn host_handshake(
    transport: Transport,
    host_id: u32,
    auth_mode: AuthMode,
    pin: Option<String>,
    screen_size: (u32, u32),
    host_name: String,
    skip_approval: bool,
    trusted_ids: Vec<u32>,
    blocked_ids: Vec<u32>,
    seen: Option<SeenPeer>,
    approvals: mpsc::Sender<ApprovalRequest>,
) -> Result<HandshakeResult, SessionError> {
    let mut ch = SecureChannel::plain(transport);

    let hello = with_timeout(ch.recv()).await?;
    let (client_pub, client_nonce, client_id) = match hello {
        Message::ClientHello {
            pubkey,
            nonce,
            client_id,
        } => (pubkey, nonce, client_id),
        other => {
            return Err(SessionError::Unexpected(format!(
                "ожидался ClientHello, получено {other:?}"
            )))
        }
    };

    let kp = crypto::KeyPair::generate();
    let host_nonce = crypto::random_nonce();
    let session_id = crypto::random_nonce();
    ch.send(&Message::HostHello {
        pubkey: kp.public_bytes(),
        nonce: host_nonce,
        host_id,
        auth_mode,
        session_id,
    })
    .await?;

    let auth = with_timeout(ch.recv()).await?;
    let (pin_proof, client_name, client_os, client_version) = match auth {
        Message::ClientAuth {
            pin_proof,
            client_name,
            client_os,
            client_version,
            ..
        } => (pin_proof, client_name, client_os, client_version),
        other => {
            return Err(SessionError::Unexpected(format!(
                "ожидался ClientAuth, получено {other:?}"
            )))
        }
    };

    if let Some(slot) = &seen {
        if let Ok(mut g) = slot.lock() {
            *g = Some(PeerIdentity {
                id: client_id,
                name: client_name.clone(),
                os: client_os.clone(),
                version: client_version.clone(),
            });
        }
    }
    let trusted = trusted_ids.contains(&client_id);

    let mut accepted = true;
    let mut reason: u8 = 0;
    // Заблокированное устройство не подключается даже с верным PIN:
    // проверка идёт до сверки PIN-кода и до запроса подтверждения.
    if blocked_ids.contains(&client_id) {
        accepted = false;
        reason = 3; // устройство заблокировано
    }
    match (accepted, auth_mode) {
        (false, _) => {}
        (true, auth_mode) => match auth_mode {
        AuthMode::Pin => {
            let expected = match &pin {
                Some(p) => crypto::pin_proof(p, client_nonce, host_nonce),
                None => [0u8; 32],
            };
            if expected != pin_proof {
                accepted = false;
                reason = 1; // неверный PIN
            }
        }
        AuthMode::Approval => {
            if !skip_approval && !trusted {
                let (tx, rx) = oneshot::channel::<bool>();
                let req = ApprovalRequest {
                    client_name: client_name.clone(),
                    client_id,
                    respond: tx,
                };
                if approvals.send(req).await.is_err() {
                    accepted = false;
                    reason = 2;
                } else {
                    match tokio::time::timeout(Duration::from_secs(60), rx).await {
                        Ok(Ok(true)) => {}
                        _ => {
                            accepted = false;
                            reason = 2; // отклонено владельцем
                        }
                    }
                }
            }
        }
        },
    }

    ch.send(&Message::HostAuthResult { accepted, reason })
        .await?;
    if !accepted {
        return Err(SessionError::Rejected(format!(
            "авторизация отклонена (код {reason})"
        )));
    }

    let key = crypto::derive_session_key(&kp.secret, &client_pub, client_nonce, host_nonce);
    ch.set_cipher(Cipher::new(&key, true));
    ch.send(&Message::SessionInfo {
        width: screen_size.0,
        height: screen_size.1,
        host_name,
    })
    .await?;

    Ok(HandshakeResult {
        channel: ch,
        peer_id: client_id,
        peer_name: client_name,
        peer_os: client_os,
        peer_version: client_version,
        session_id,
        screen_size: Some(screen_size),
    })
}

/// Рукопожатие на стороне клиента (управляющего).
pub async fn client_handshake(
    transport: Transport,
    client_id: u32,
    client_name: String,
    pin: Option<String>,
) -> Result<HandshakeResult, SessionError> {
    let mut ch = SecureChannel::plain(transport);
    let kp = crypto::KeyPair::generate();
    let client_nonce = crypto::random_nonce();

    ch.send(&Message::ClientHello {
        pubkey: kp.public_bytes(),
        nonce: client_nonce,
        client_id,
    })
    .await?;

    let host_hello = with_timeout(ch.recv()).await?;
    let (host_pub, host_nonce, host_id, session_id) = match host_hello {
        Message::HostHello {
            pubkey,
            nonce,
            host_id,
            session_id,
            ..
        } => (pubkey, nonce, host_id, session_id),
        other => {
            return Err(SessionError::Unexpected(format!(
                "ожидался HostHello, получено {other:?}"
            )))
        }
    };

    let proof = match &pin {
        Some(p) => crypto::pin_proof(p, client_nonce, host_nonce),
        None => [0u8; 32],
    };
    ch.send(&Message::ClientAuth {
        pin_proof: proof,
        has_pin: pin.is_some(),
        client_name: client_name.clone(),
        client_os: client_os(),
        client_version: env!("CARGO_PKG_VERSION").to_string(),
    })
    .await?;

    let result = with_timeout(ch.recv()).await?;
    match result {
        Message::HostAuthResult {
            accepted: true, ..
        } => {}
        Message::HostAuthResult {
            accepted: false,
            reason,
        } => {
            return Err(SessionError::Rejected(format!(
                "подключение отклонено (код {reason})"
            )))
        }
        other => {
            return Err(SessionError::Unexpected(format!(
                "ожидался HostAuthResult, получено {other:?}"
            )))
        }
    }

    let key = crypto::derive_session_key(&kp.secret, &host_pub, client_nonce, host_nonce);
    ch.set_cipher(Cipher::new(&key, false));

    let info = with_timeout(ch.recv()).await?;
    let (w, h, host_name) = match info {
        Message::SessionInfo {
            width,
            height,
            host_name,
        } => (width, height, host_name),
        other => {
            return Err(SessionError::Unexpected(format!(
                "ожидался SessionInfo, получено {other:?}"
            )))
        }
    };

    Ok(HandshakeResult {
        channel: ch,
        peer_id: host_id,
        // Хост тоже сообщает, на чём он работает: пригодится обратному подключению.
        peer_os: client_os(),
        peer_version: env!("CARGO_PKG_VERSION").to_string(),
        peer_name: host_name,
        session_id,
        screen_size: Some((w, h)),
    })
}
