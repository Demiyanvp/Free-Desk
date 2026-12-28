//! Free-Desk: ядро протокола удалённого рабочего стола.
//!
//! Модули:
//! - [`protocol`] — бинарный протокол сообщений (см. `docs/PROTOCOL.md`);
//! - [`permissions`] — профили прав (`PermissionProfile`);
//! - [`audit`] — журнал событий JSONL;
//! - [`devices`] — реестр устройств и условный доступ;
//! - [`crypto`] — шифрование сессии X25519 + ChaCha20-Poly1305;
//! - [`id`] — генерация 9-значного ID компьютера;
//! - [`net`] — транспорты TCP/UDP и шифрованный канал;
//! - [`session`] — рукопожатие хоста и клиента (PIN / подтверждение);
//! - [`punch`] — пробитие NAT (UDP hole punching);
//! - [`signaling`] — клиент rendezvous-сервера (JSON по TCP);
//! - [`video`] — кодирование/декодирование JPEG-кадров экрана;
//! - [`discovery`] — поиск компьютеров в локальной сети (UDP-broadcast).

pub mod audit;
pub mod client;
pub mod crypto;
pub mod devices;
pub mod discovery;
pub mod id;
pub mod net;
pub mod permissions;
pub mod protocol;
pub mod punch;
pub mod session;
pub mod signaling;
pub mod video;
