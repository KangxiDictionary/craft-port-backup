// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::str::FromStr;

use crate::error::{AuthError, Result};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use tracing::debug;
use uuid::Uuid;

pub const MIN_USERNAME_LEN: usize = 3;
pub const MAX_USERNAME_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    /// Local offline-mode account.
    Offline,
    /// Microsoft OAuth 2.0 account.
    Microsoft,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub uuid: Uuid,
    pub username: String,
    pub account_type: AccountType,
    #[serde(default)]
    pub skin_url: Option<String>,
}

impl Account {
    pub fn new_offline(username: impl Into<String>) -> Result<Self> {
        let username = username.into();
        Self::validate_username(&username)?;

        let uuid = Self::generate_offline_uuid(&username);
        debug!(
            "Created offline account for user '{}' with UUID {}",
            username, uuid
        );

        Ok(Self {
            uuid,
            username,
            account_type: AccountType::Offline,
            skin_url: None,
        })
    }

    pub fn new_microsoft(
        username: impl Into<String>,
        uuid: impl Into<String>,
        skin_url: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            uuid: Uuid::from_str(&uuid.into())?,
            username: username.into(),
            account_type: AccountType::Microsoft,
            skin_url,
        })
    }

    /// Validates that a Minecraft username is 3-16 characters and contains only ASCII
    /// alphanumeric characters or underscores (`_`).
    pub fn validate_username(username: &str) -> Result<()> {
        if username.is_empty() {
            return Err(AuthError::EmptyUsername);
        }
        let len = username.chars().count();
        if !(MIN_USERNAME_LEN..=MAX_USERNAME_LEN).contains(&len) {
            return Err(AuthError::InvalidUsernameLength { len });
        }

        if let Some(ch) = username
            .chars()
            .find(|&c| !(c.is_ascii_alphanumeric() || c == '_'))
        {
            return Err(AuthError::InvalidUsernameChar { ch });
        }

        Ok(())
    }

    pub fn generate_offline_uuid(username: &str) -> Uuid {
        let mut hasher = Md5::new();
        hasher.update(b"OfflinePlayer:");
        hasher.update(username.as_bytes());
        let digest: [u8; 16] = hasher.finalize().into();

        uuid::Builder::from_md5_bytes(digest).into_uuid()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_username_empty() {
        let err = Account::validate_username("").unwrap_err();
        assert!(matches!(err, AuthError::EmptyUsername));
    }

    #[test]
    fn test_validate_username_valid() {
        assert!(Account::validate_username("abc").is_ok());
        assert!(Account::validate_username("Player_1").is_ok());
        assert!(Account::validate_username("Steve").is_ok());
        assert!(Account::validate_username("1234567890123456").is_ok());
    }

    #[test]
    fn test_validate_username_length_boundaries() {
        assert!(matches!(
            Account::validate_username("ab").unwrap_err(),
            AuthError::InvalidUsernameLength { len: 2 }
        ));
        assert!(matches!(
            Account::validate_username("a".repeat(17).as_str()).unwrap_err(),
            AuthError::InvalidUsernameLength { len: 17 }
        ));
    }

    #[test]
    fn test_validate_username_invalid_chars() {
        assert!(matches!(
            Account::validate_username("Player-1").unwrap_err(),
            AuthError::InvalidUsernameChar { ch: '-' }
        ));
        assert!(matches!(
            Account::validate_username("Player 1").unwrap_err(),
            AuthError::InvalidUsernameChar { ch: ' ' }
        ));
        assert!(matches!(
            Account::validate_username("Player!").unwrap_err(),
            AuthError::InvalidUsernameChar { ch: '!' }
        ));
        assert!(matches!(
            Account::validate_username("测试玩家").unwrap_err(),
            AuthError::InvalidUsernameChar { ch: '测' }
        ));
    }

    #[test]
    fn test_generate_offline_uuid_known_vectors() {
        let steve_uuid = Account::generate_offline_uuid("Steve");
        assert_eq!(
            steve_uuid.to_string(),
            "5627dd98-e6be-3c21-b8a8-e92344183641"
        );
        assert_eq!(steve_uuid.get_version_num(), 3);

        let alex_uuid = Account::generate_offline_uuid("Alex");
        assert_eq!(
            alex_uuid.to_string(),
            "36532b5e-c442-3dbb-a24c-c7e55d0f979a"
        );
        assert_eq!(alex_uuid.get_version_num(), 3);
    }

    #[test]
    fn test_new_offline_success() {
        let account = Account::new_offline("Steve").expect("Account creation should succeed");
        assert_eq!(account.username, "Steve");
        assert_eq!(account.account_type, AccountType::Offline);
        assert_eq!(account.uuid, Account::generate_offline_uuid("Steve"));
    }

    #[test]
    fn test_new_offline_invalid() {
        let err = Account::new_offline("ab").unwrap_err();
        assert!(matches!(err, AuthError::InvalidUsernameLength { len: 2 }));
    }

    #[test]
    fn test_account_type_and_clone() {
        let t1 = AccountType::Offline;
        let t2 = AccountType::Microsoft;
        assert_ne!(t1, t2);
        assert_eq!(t1, t1.clone());

        let account = Account::new_offline("Steve").unwrap();
        let cloned = account.clone();
        assert_eq!(account, cloned);
    }

    #[test]
    fn test_new_microsoft_valid_hyphenated_uuid() {
        let uuid_str = "550e8400-e29b-41d4-a716-446655440000";
        let account = Account::new_microsoft("Steve", uuid_str, None).unwrap();
        assert_eq!(account.username, "Steve");
        assert_eq!(account.account_type, AccountType::Microsoft);
        assert_eq!(account.uuid.to_string(), uuid_str);
    }

    #[test]
    fn test_new_microsoft_valid_simple_hex_uuid() {
        let hex_str = "4566e69fc90748ee8d71d7ba5aaafced";
        let account = Account::new_microsoft("Alex", hex_str, None).unwrap();
        assert_eq!(account.username, "Alex");
        assert_eq!(account.account_type, AccountType::Microsoft);
        assert_eq!(account.uuid.simple().to_string(), hex_str);
    }

    #[test]
    fn test_new_microsoft_invalid_uuid() {
        let err = Account::new_microsoft("Steve", "not-a-valid-uuid", None).unwrap_err();
        assert!(matches!(err, AuthError::Uuid(_)));
    }

    #[test]
    fn test_new_microsoft_with_skin_url_and_offline_default() {
        let offline = Account::new_offline("Steve").unwrap();
        assert_eq!(offline.skin_url, None);

        let url = "https://textures.minecraft.net/texture/abc123".to_string();
        let ms = Account::new_microsoft(
            "Alex",
            "4566e69fc90748ee8d71d7ba5aaafced",
            Some(url.clone()),
        )
        .unwrap();
        assert_eq!(ms.skin_url.as_deref(), Some(url.as_str()));
    }

    #[test]
    fn test_account_serde_skin_url_compatibility() {
        let legacy_json = r#"{
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "username": "Steve",
            "account_type": "microsoft"
        }"#;
        let legacy: Account = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.username, "Steve");
        assert_eq!(legacy.account_type, AccountType::Microsoft);
        assert_eq!(legacy.skin_url, None);

        let with_skin = Account::new_microsoft(
            "Alex",
            "550e8400-e29b-41d4-a716-446655440000",
            Some("https://textures.minecraft.net/texture/xyz".to_string()),
        )
        .unwrap();
        let serialized = serde_json::to_string(&with_skin).unwrap();
        let deserialized: Account = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized, with_skin);
    }
}
