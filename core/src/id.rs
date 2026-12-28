//! Генерация 9-значного ID компьютера (как в AnyDesk/RustDesk).

use sha2::{Digest, Sha256};

/// Сгенерировать стабильный 9-значный ID из зерна (например, имени компьютера).
pub fn generate_id(seed: &[u8]) -> u32 {
    let h = Sha256::digest(seed);
    let n = u32::from_le_bytes(h[..4].try_into().expect("4 байта хеша"));
    100_000_000 + (n % 900_000_000)
}

/// Отформатировать ID как `123 456 789`.
pub fn format_id(id: u32) -> String {
    let s = format!("{:09}", id);
    format!("{} {} {}", &s[0..3], &s[3..6], &s[6..9])
}

/// Разобрать ID из строки (допускаются пробелы и дефисы).
pub fn parse_id(s: &str) -> Option<u32> {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() != 9 {
        return None;
    }
    digits.parse::<u32>().ok()
}

/// Зерно для ID: имя компьютера + имя пользователя.
pub fn machine_seed() -> Vec<u8> {
    let mut s = Vec::new();
    for var in ["COMPUTERNAME", "HOSTNAME", "USERNAME", "USER"] {
        if let Ok(v) = std::env::var(var) {
            s.extend_from_slice(v.as_bytes());
            s.push(b'|');
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_id_range() {
        let id = generate_id(b"test");
        assert!((100_000_000..=999_999_999).contains(&id));
        assert_eq!(id, generate_id(b"test"));
    }

    #[test]
    fn test_format_parse() {
        assert_eq!(format_id(123456789), "123 456 789");
        assert_eq!(parse_id("123 456 789"), Some(123456789));
        assert_eq!(parse_id("123-456-789"), Some(123456789));
        assert_eq!(parse_id("123"), None);
        assert_eq!(parse_id("abcdefghi"), None);
    }
}
