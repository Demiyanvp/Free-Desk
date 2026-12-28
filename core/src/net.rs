//! Транспорт (TCP/UDP) и шифрованный канал поверх него.

use crate::crypto::Cipher;
use crate::protocol::{self, Message};
use crate::session::SessionError;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpStream, UdpSocket};

/// Транспортный слой: TCP-поток (прямое подключение / ретрансляция)
/// или UDP-сокет (P2P после пробития NAT).
pub enum Transport {
    Tcp(TcpStream),
    Udp(Arc<UdpSocket>),
}

impl Transport {
    pub async fn send_body(&mut self, body: &[u8]) -> io::Result<()> {
        match self {
            Transport::Tcp(s) => {
                s.write_all(&protocol::encode_frame(body)).await?;
                s.flush().await
            }
            Transport::Udp(s) => {
                s.send(body).await?;
                Ok(())
            }
        }
    }

    pub async fn recv_body(&mut self) -> io::Result<Vec<u8>> {
        match self {
            Transport::Tcp(s) => {
                let mut len_buf = [0u8; 4];
                s.read_exact(&mut len_buf).await?;
                let len = u32::from_le_bytes(len_buf) as usize;
                if len > protocol::MAX_FRAME_SIZE as usize {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "кадр превышает максимальный размер",
                    ));
                }
                let mut buf = vec![0u8; len];
                s.read_exact(&mut buf).await?;
                Ok(buf)
            }
            Transport::Udp(s) => {
                let mut buf = vec![0u8; 65536];
                let n = s.recv(&mut buf).await?;
                buf.truncate(n);
                Ok(buf)
            }
        }
    }
}

/// Канал с поддержкой шифрования. До рукопожатия `cipher` равен None
/// (сообщения идут открытым текстом), после — все сообщения шифруются.
pub struct SecureChannel {
    transport: Transport,
    cipher: Option<Cipher>,
}

impl SecureChannel {
    pub fn plain(transport: Transport) -> Self {
        Self {
            transport,
            cipher: None,
        }
    }

    pub fn set_cipher(&mut self, cipher: Cipher) {
        self.cipher = Some(cipher);
    }

    pub async fn send(&mut self, msg: &Message) -> Result<(), SessionError> {
        let body = protocol::encode(msg);
        let data = match &mut self.cipher {
            Some(c) => c.encrypt(&body)?,
            None => body,
        };
        self.transport.send_body(&data).await?;
        Ok(())
    }

    pub async fn recv(&mut self) -> Result<Message, SessionError> {
        let data = self.transport.recv_body().await?;
        let body = match &self.cipher {
            Some(c) => c.decrypt(&data)?,
            None => data,
        };
        Ok(protocol::decode(&body)?)
    }

    /// Разделить канал на независимые половины для отправки и приёма
    /// (нужно для параллельных задач захвата экрана и обработки ввода).
    pub fn split(self) -> (ChannelWriter, ChannelReader) {
        let cipher = self
            .cipher
            .expect("split() вызывается только после рукопожатия");
        let (send_cipher, recv_cipher) = cipher.split();
        match self.transport {
            Transport::Tcp(stream) => {
                let (read, write) = stream.into_split();
                (
                    ChannelWriter {
                        inner: WriteInner::Tcp(write),
                        cipher: send_cipher,
                    },
                    ChannelReader {
                        inner: ReadInner::Tcp(read),
                        cipher: recv_cipher,
                    },
                )
            }
            Transport::Udp(socket) => (
                ChannelWriter {
                    inner: WriteInner::Udp(socket.clone()),
                    cipher: send_cipher,
                },
                ChannelReader {
                    inner: ReadInner::Udp(socket),
                    cipher: recv_cipher,
                },
            ),
        }
    }
}

enum WriteInner {
    Tcp(OwnedWriteHalf),
    Udp(Arc<UdpSocket>),
}

enum ReadInner {
    Tcp(OwnedReadHalf),
    Udp(Arc<UdpSocket>),
}

/// Половина канала для отправки сообщений.
pub struct ChannelWriter {
    inner: WriteInner,
    cipher: Cipher,
}

impl ChannelWriter {
    pub async fn send(&mut self, msg: &Message) -> Result<(), SessionError> {
        let body = protocol::encode(msg);
        let data = self.cipher.encrypt(&body)?;
        match &mut self.inner {
            WriteInner::Tcp(s) => {
                s.write_all(&protocol::encode_frame(&data)).await?;
                s.flush().await?;
            }
            WriteInner::Udp(s) => {
                s.send(&data).await?;
            }
        }
        Ok(())
    }
}

/// Половина канала для приёма сообщений.
pub struct ChannelReader {
    inner: ReadInner,
    cipher: Cipher,
}

impl ChannelReader {
    pub async fn recv(&mut self) -> Result<Message, SessionError> {
        let data = match &mut self.inner {
            ReadInner::Tcp(s) => {
                let mut len_buf = [0u8; 4];
                s.read_exact(&mut len_buf).await?;
                let len = u32::from_le_bytes(len_buf) as usize;
                if len > protocol::MAX_FRAME_SIZE as usize {
                    return Err(SessionError::Io(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "кадр превышает максимальный размер",
                    )));
                }
                let mut buf = vec![0u8; len];
                s.read_exact(&mut buf).await?;
                buf
            }
            ReadInner::Udp(s) => {
                let mut buf = vec![0u8; 65536];
                let n = s.recv(&mut buf).await?;
                buf.truncate(n);
                buf
            }
        };
        let body = self.cipher.decrypt(&data)?;
        Ok(protocol::decode(&body)?)
    }
}
