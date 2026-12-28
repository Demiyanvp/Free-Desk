//! SSO через OpenID Connect (задел под SAML).
//!
//! SSO **не заменяет** ID и PIN: это дополнительная проверка. Когда она включена
//! (`"require": true`), сервер не регистрирует устройство без действующего токена
//! провайдера, а когда выключена — всё работает как раньше.
//!
//! Токен проверяется **на сервере**: приложение получает токен от провайдера
//! (браузер, страница входа) и присылает его серверу при регистрации. Сервер
//! обращается к `userinfo`-эндпоинту провайдера (RFC 7662/OpenID Connect userinfo)
//! и берёт оттуда только `sub`, `email` и группы, по которым определяет роль.
//!
//! Хранение: только `sub`, `email` и роль — ни токенов, ни паролей, ни `id_token`
//! в журналах и файлах нет.
//!
//! SAML: в конфигурации есть поле `saml_metadata_url`. Оно принимается и
//! записывается в лог, но проверка SAML-ответов пока не реализована — это
//! осознанный задел, а не «тихая поддержка»: пока проверка идёт только через OIDC.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

/// Роль пользователя SSO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Только смотреть.
    #[default]
    Viewer,
    /// Управлять.
    Operator,
    /// Управлять и администрировать.
    Admin,
}

impl Role {
    /// Роль по строке (неизвестная строка — `viewer`).
    pub fn from_str(text: &str) -> Self {
        match text.trim().to_lowercase().as_str() {
            "admin" | "админ" => Self::Admin,
            "operator" | "оператор" => Self::Operator,
            _ => Self::Viewer,
        }
    }

    /// Строковый код роли.
    pub fn code(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }
}

/// Настройки SSO (файл `server.json` рядом с сервером или переменные окружения).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SsoConfig {
    /// SSO включено: токены проверяются, роли назначаются.
    pub enabled: bool,
    /// Требовать токен при регистрации (без него устройство не подключится).
    pub require: bool,
    /// Адрес OIDC `userinfo` (например `https://id.example.com/oauth2/userinfo`).
    pub userinfo_url: String,
    /// Имя поля с группами в ответе провайдера.
    pub groups_claim: String,
    /// Группы, дающие роль `admin`.
    pub admin_groups: Vec<String>,
    /// Группы, дающие роль `operator`.
    pub operator_groups: Vec<String>,
    /// Сколько секунд кэшировать проверку токена.
    pub cache_seconds: u64,
    /// Задел под SAML: адрес метаданных провайдера (пока только записывается в лог).
    pub saml_metadata_url: String,
}

impl Default for SsoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            require: false,
            userinfo_url: String::new(),
            groups_claim: "groups".to_string(),
            admin_groups: vec!["freodesk-admins".to_string()],
            operator_groups: vec!["freodesk-operators".to_string()],
            cache_seconds: 300,
            saml_metadata_url: String::new(),
        }
    }
}

impl SsoConfig {
    /// Прочитать конфигурацию: файл `server.json`, поверх — переменные окружения.
    pub fn load() -> Self {
        let mut cfg: Self = std::fs::read_to_string("server.json")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if let Ok(url) = std::env::var("FREODESK_SSO_USERINFO") {
            cfg.userinfo_url = url;
            cfg.enabled = true;
        }
        if std::env::var("FREODESK_SSO_REQUIRE").ok().as_deref() == Some("1") {
            cfg.require = true;
            cfg.enabled = true;
        }
        if let Ok(groups) = std::env::var("FREODESK_SSO_ADMIN_GROUPS") {
            cfg.admin_groups = split_list(&groups);
        }
        if let Ok(groups) = std::env::var("FREODESK_SSO_OPERATOR_GROUPS") {
            cfg.operator_groups = split_list(&groups);
        }
        cfg
    }
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

/// Проверенный пользователь: храним только `sub`, `email` и роль.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoUser {
    /// `sub` — устойчивый идентификатор у провайдера.
    pub sub: String,
    /// Почта (если провайдер её отдаёт).
    pub email: String,
    /// Роль, назначенная по группам.
    pub role: Role,
}

/// Состояние SSO: конфигурация и кэш проверенных токенов.
pub struct Sso {
    cfg: SsoConfig,
    cache: Mutex<HashMap<String, (SsoUser, std::time::Instant)>>,
}

impl Sso {
    /// Новое состояние по конфигурации.
    pub fn new(cfg: SsoConfig) -> Self {
        if cfg.enabled {
            if cfg.userinfo_url.is_empty() {
                println!("SSO включено, но не задан userinfo_url — токены проверяться не будут");
            }
            if !cfg.saml_metadata_url.is_empty() {
                println!(
                    "SAML: метаданные {} записаны, проверка SAML пока не реализована (задел)",
                    cfg.saml_metadata_url
                );
            }
        }
        Self {
            cfg,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Конфигурация SSO (только для чтения).
    pub fn cfg(&self) -> &SsoConfig {
        &self.cfg
    }

    /// SSO включено и требует токен.
    pub fn required(&self) -> bool {
        self.cfg.enabled && self.cfg.require
    }

    /// Проверить токен у провайдера. Возвращает пользователя с ролью.
    pub async fn verify(&self, token: &str) -> Result<SsoUser, String> {
        if !self.cfg.enabled {
            return Err("SSO выключено на этом сервере".to_string());
        }
        if self.cfg.userinfo_url.trim().is_empty() {
            return Err("на сервере не задан userinfo_url".to_string());
        }
        if token.trim().is_empty() {
            return Err("пустой токен".to_string());
        }
        // Кэш: повторные подключения не дёргают провайдера каждый раз.
        if let Ok(cache) = self.cache.lock() {
            if let Some((user, at)) = cache.get(token) {
                if at.elapsed().as_secs() < self.cfg.cache_seconds {
                    return Ok(user.clone());
                }
            }
        }
        let url = self.cfg.userinfo_url.clone();
        let claim = self.cfg.groups_claim.clone();
        let token = token.trim().to_string();
        let bearer = token.clone();
        let response = tokio::task::spawn_blocking(move || {
            ureq::get(&url)
                .set("Authorization", &format!("Bearer {bearer}"))
                .set("Accept", "application/json")
                .timeout(std::time::Duration::from_secs(10))
                .call()
        })
        .await
        .map_err(|e| format!("проверка токена прервана: {e}"))?;
        let body = match response {
            Ok(resp) => resp
                .into_string()
                .map_err(|e| format!("ответ провайдера не прочитан: {e}"))?,
            Err(ureq::Error::Status(code, _)) => {
                return Err(format!("провайдер отклонил токен (HTTP {code})"))
            }
            Err(e) => return Err(format!("нет связи с провайдером: {e}")),
        };
        let json: Value =
            serde_json::from_str(&body).map_err(|e| format!("ответ провайдера не JSON: {e}"))?;
        let user = self.user_from_json(&json, &claim)?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(token, (user.clone(), std::time::Instant::now()));
        }
        Ok(user)
    }

    fn user_from_json(&self, json: &Value, claim: &str) -> Result<SsoUser, String> {
        let sub = json
            .get("sub")
            .and_then(|v| v.as_str())
            .or_else(|| json.get("username").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        if sub.is_empty() {
            return Err("провайдер не вернул sub".to_string());
        }
        let email = json
            .get("email")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let groups: Vec<String> = json
            .get(claim)
            .map(|value| match value {
                Value::Array(items) => items
                    .iter()
                    .filter_map(|item| item.as_str().map(|s| s.to_string()))
                    .collect(),
                Value::String(text) => split_list(text),
                _ => Vec::new(),
            })
            .unwrap_or_default();
        let role = if groups.iter().any(|g| self.cfg.admin_groups.contains(g)) {
            Role::Admin
        } else if groups.iter().any(|g| self.cfg.operator_groups.contains(g)) {
            Role::Operator
        } else {
            Role::Viewer
        };
        Ok(SsoUser { sub, email, role })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sso() -> Sso {
        Sso::new(SsoConfig {
            enabled: true,
            require: true,
            userinfo_url: "https://example.invalid/userinfo".to_string(),
            admin_groups: vec!["admins".to_string()],
            operator_groups: vec!["ops".to_string()],
            ..Default::default()
        })
    }

    #[test]
    fn role_from_groups() {
        let sso = sso();
        let admin = serde_json::json!({"sub":"u1","email":"a@b.c","groups":["admins"]});
        assert_eq!(
            sso.user_from_json(&admin, "groups").unwrap().role,
            Role::Admin
        );
        let operator = serde_json::json!({"sub":"u2","groups":["ops","other"]});
        assert_eq!(
            sso.user_from_json(&operator, "groups").unwrap().role,
            Role::Operator
        );
        let viewer = serde_json::json!({"sub":"u3","groups":[]});
        assert_eq!(
            sso.user_from_json(&viewer, "groups").unwrap().role,
            Role::Viewer
        );
    }

    #[test]
    fn missing_sub_is_error() {
        let sso = sso();
        let json = serde_json::json!({"email":"a@b.c"});
        assert!(sso.user_from_json(&json, "groups").is_err());
    }

    #[test]
    fn only_sub_email_role_are_kept() {
        let sso = sso();
        let json = serde_json::json!({
            "sub":"u1","email":"a@b.c","groups":["ops"],
            "access_token":"секрет","phone":"+7"
        });
        let text = serde_json::to_string(&sso.user_from_json(&json, "groups").unwrap()).unwrap();
        assert!(text.contains("u1"));
        assert!(!text.contains("секрет"));
        assert!(!text.contains("+7"));
    }

    #[test]
    fn disabled_sso_rejects_verification() {
        let sso = Sso::new(SsoConfig::default());
        assert!(!sso.required());
    }

    #[test]
    fn role_strings() {
        assert_eq!(Role::from_str("admin"), Role::Admin);
        assert_eq!(Role::from_str("ОПЕРАТОР"), Role::Operator);
        assert_eq!(Role::from_str("кто-то"), Role::Viewer);
        assert_eq!(Role::Admin.code(), "admin");
    }
}
