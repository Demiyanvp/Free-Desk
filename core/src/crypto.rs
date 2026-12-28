//! Шифрование сессии: X25519 (обмен ключами) + ChaCha20-Poly1305 (AEAD).
//!
//! Схема рукопожатия (упрощённый Noise-подобный обмен):
//! 1. Обе стороны генерируют эфемерную пару X25519 и обмениваются публичными ключами.
//! 2. Общий секрет = ECDH(наш приватный, их публичный).
//! 3. Ключ сессии = SHA-256("freodesk-session-v1" || shared || client_nonce || host_nonce).
//! 4. Каждый зашифрованный блок: `[12 байт nonce][ciphertext]`.
//!    Nonce = `[u8 направление][3 нуля][u64 счётчик LE]`, направление 1 = клиент→хост, 2 = хост→клиент.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::RngCore;
use sha2::{Digest, Sha256};
use thiserror::Error;
use x25519_dalek::{PublicKey, StaticSecret};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("ошибка шифрования")]
    Encryption,
    #[error("ошибка расшифровки или подделка данных")]
    Decryption,
    #[error("зашифрованный блок слишком короткий")]
    TooShort,
    #[error("неверная длина ключа")]
    InvalidKey,
}

pub fn random_nonce() -> u64 {
    let mut b = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut b);
    u64::from_le_bytes(b)
}

/// Эфемерная пара ключей X25519.
pub struct KeyPair {
    pub secret: StaticSecret,
    pub public: PublicKey,
}

impl KeyPair {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        let secret = StaticSecret::from(bytes);
        let public = PublicKey::from(&secret);
        Self { secret, public }
    }

    pub fn public_bytes(&self) -> [u8; 32] {
        self.public.to_bytes()
    }
}

/// Вывести ключ сессии из ECDH-обмена и двух nonce.
pub fn derive_session_key(
    our_secret: &StaticSecret,
    their_public: &[u8; 32],
    client_nonce: u64,
    host_nonce: u64,
) -> [u8; 32] {
    let their = PublicKey::from(*their_public);
    let shared = our_secret.diffie_hellman(&their).to_bytes();
    let mut h = Sha256::new();
    h.update(b"freodesk-session-v1");
    h.update(shared);
    h.update(client_nonce.to_le_bytes());
    h.update(host_nonce.to_le_bytes());
    let digest = h.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    key
}

/// Доказательство знания PIN: SHA-256(pin || client_nonce || host_nonce).
/// Сам PIN по сети не передаётся.
pub fn pin_proof(pin: &str, client_nonce: u64, host_nonce: u64) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(pin.as_bytes());
    h.update(client_nonce.to_le_bytes());
    h.update(host_nonce.to_le_bytes());
    let digest = h.finalize();
    let mut proof = [0u8; 32];
    proof.copy_from_slice(&digest);
    proof
}

/// Шифратор сессии. После рукопожатия создаётся два независимых экземпляра
/// (для отправки и для приёма) — счётчики направлений не пересекаются.
#[derive(Clone)]
pub struct Cipher {
    key: [u8; 32],
    send_counter: u64,
    dir_send: u8,
}

impl Cipher {
    /// `is_host` — true для стороны хоста (направление отправки = 2).
    pub fn new(key: &[u8; 32], is_host: bool) -> Self {
        Self {
            key: *key,
            send_counter: 0,
            dir_send: if is_host { 2 } else { 1 },
        }
    }

    /// Разделить шифратор на независимые половины для отправки и приёма.
    /// Вызывается сразу после рукопожатия, когда счётчики ещё равны нулю.
    pub fn split(&self) -> (Cipher, Cipher) {
        (
            Cipher::new(&self.key, self.dir_send == 2),
            Cipher::new(&self.key, self.dir_send != 2),
        )
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let cipher =
            ChaCha20Poly1305::new_from_slice(&self.key).map_err(|_| CryptoError::InvalidKey)?;
        let mut nonce = [0u8; 12];
        nonce[0] = self.dir_send;
        nonce[4..12].copy_from_slice(&self.send_counter.to_le_bytes());
        self.send_counter += 1;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext)
            .map_err(|_| CryptoError::Encryption)?;
        let mut out = Vec::with_capacity(12 + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    pub fn decrypt(&self, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if data.len() < 12 {
            return Err(CryptoError::TooShort);
        }
        let cipher =
            ChaCha20Poly1305::new_from_slice(&self.key).map_err(|_| CryptoError::InvalidKey)?;
        let nonce = &data[..12];
        cipher
            .decrypt(Nonce::from_slice(nonce), &data[12..])
            .map_err(|_| CryptoError::Decryption)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_key_exchange() {
        let a = KeyPair::generate();
        let b = KeyPair::generate();
        let ka = derive_session_key(&a.secret, &b.public_bytes(), 11, 22);
        let kb = derive_session_key(&b.secret, &a.public_bytes(), 11, 22);
        assert_eq!(ka, kb);
        assert_ne!(ka, [0u8; 32]);
    }

    #[test]
    fn test_encrypt_decrypt() {
        let key = [5u8; 32];
        let mut c1 = Cipher::new(&key, false);
        let c2 = Cipher::new(&key, true);
        let ct = c1.encrypt("секретное сообщение".as_bytes()).unwrap();
        assert_ne!(ct, "секретное сообщение".as_bytes().to_vec());
        let pt = c2.decrypt(&ct).unwrap();
        assert_eq!(pt, "секретное сообщение".as_bytes().to_vec());
    }

    #[test]
    fn test_tamper_detected() {
        let key = [5u8; 32];
        let mut c1 = Cipher::new(&key, false);
        let c2 = Cipher::new(&key, true);
        let mut ct = c1.encrypt("данные".as_bytes()).unwrap();
        let last = ct.len() - 1;
        ct[last] ^= 0xff;
        assert!(c2.decrypt(&ct).is_err());
    }

    #[test]
    fn test_pin_proof() {
        let p1 = pin_proof("1234", 1, 2);
        let p2 = pin_proof("1234", 1, 2);
        let p3 = pin_proof("9999", 1, 2);
        assert_eq!(p1, p2);
        assert_ne!(p1, p3);
    }
}
