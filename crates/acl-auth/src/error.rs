// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::PathBuf;

use thiserror::Error;
use uuid::Uuid;

/// Error type for authentication and account management operations.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("Username cannot be empty")]
    EmptyUsername,

    #[error("Username length must be between 3 and 16 characters, got {len}")]
    InvalidUsernameLength { len: usize },

    #[error(
        "Username contains invalid character '{ch}'; only ASCII alphanumeric characters and underscores are allowed"
    )]
    InvalidUsernameChar { ch: char },

    #[error("The account with UUID '{uuid}' does not exist")]
    AccountNotFound { uuid: Uuid },

    #[error("I/O error at path '{path}': {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Uuid error: {0}")]
    Uuid(#[from] uuid::Error),

    #[error("Failed to parse JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Network request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Failed to parse URL: {0}")]
    UrlParse(#[from] url::ParseError),

    #[error("OAuth login timed out waiting for browser callback")]
    OAuthTimeout,

    #[error("OAuth state mismatch")]
    StateMismatch,

    #[error("OAuth callback returned error '{error}': {description}")]
    OAuthCallbackError { error: String, description: String },

    #[error("Invalid OAuth callback request: {reason}")]
    InvalidCallbackRequest { reason: String },

    #[error("Microsoft OAuth token request failed ({status}): {message}")]
    TokenRequestFailed { status: u16, message: String },

    #[error("Socket I/O error: {0}")]
    Socket(#[from] std::io::Error),

    #[error("Microsoft refresh token is expired")]
    RefreshTokenExpired,

    #[error("Keyring error: {0}")]
    Keyring(#[from] oo7::Error),

    #[error("Failed to find credential")]
    CredentialNotFound,
}

pub type Result<T> = std::result::Result<T, AuthError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auth_error_display() {
        assert_eq!(
            AuthError::EmptyUsername.to_string(),
            "Username cannot be empty"
        );
        assert_eq!(
            AuthError::InvalidUsernameLength { len: 2 }.to_string(),
            "Username length must be between 3 and 16 characters, got 2"
        );
        assert_eq!(
            AuthError::InvalidUsernameChar { ch: '@' }.to_string(),
            "Username contains invalid character '@'; only ASCII alphanumeric characters and underscores are allowed"
        );
        let test_uuid = Uuid::nil();
        assert_eq!(
            AuthError::AccountNotFound { uuid: test_uuid }.to_string(),
            format!("The account with UUID '{test_uuid}' does not exist")
        );
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        assert_eq!(
            AuthError::Io {
                path: PathBuf::from("/test/path"),
                source: io_err,
            }
            .to_string(),
            "I/O error at path '/test/path': file not found"
        );
        let json_err = serde_json::from_str::<serde_json::Value>("invalid json").unwrap_err();
        let expected_json_msg = format!("Failed to parse JSON: {json_err}");
        assert_eq!(AuthError::Json(json_err).to_string(), expected_json_msg);
    }

    #[test]
    fn test_auth_error_display_new_variants() {
        assert_eq!(
            AuthError::OAuthTimeout.to_string(),
            "OAuth login timed out waiting for browser callback"
        );
        assert_eq!(AuthError::StateMismatch.to_string(), "OAuth state mismatch");
        assert_eq!(
            AuthError::OAuthCallbackError {
                error: "access_denied".to_string(),
                description: "user cancelled".to_string(),
            }
            .to_string(),
            "OAuth callback returned error 'access_denied': user cancelled"
        );
        assert_eq!(
            AuthError::InvalidCallbackRequest {
                reason: "unexpected path".to_string(),
            }
            .to_string(),
            "Invalid OAuth callback request: unexpected path"
        );
        assert_eq!(
            AuthError::TokenRequestFailed {
                status: 400,
                message: "bad request".to_string(),
            }
            .to_string(),
            "Microsoft OAuth token request failed (400): bad request"
        );
        assert_eq!(
            AuthError::RefreshTokenExpired.to_string(),
            "Microsoft refresh token is expired"
        );
        assert_eq!(
            AuthError::UrlParse(url::ParseError::EmptyHost).to_string(),
            "Failed to parse URL: empty host"
        );
        let uuid_err = uuid::Uuid::parse_str("invalid").unwrap_err();
        let expected_uuid_msg = format!("Uuid error: {uuid_err}");
        assert_eq!(AuthError::Uuid(uuid_err).to_string(), expected_uuid_msg);
    }

    #[test]
    fn test_auth_error_credential_and_keyring_display() {
        assert_eq!(
            AuthError::CredentialNotFound.to_string(),
            "Failed to find credential"
        );

        let keyring_err = oo7::Error::from(oo7::dbus::Error::NotFound("item".to_string()));
        let expected_msg = format!("Keyring error: {keyring_err}");
        let auth_err = AuthError::from(keyring_err);
        assert_eq!(auth_err.to_string(), expected_msg);
    }
}
