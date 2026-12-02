// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use acl_common::keyring;
use uuid::Uuid;

use crate::microsoft::types::MicrosoftTokenBundle;
use crate::{AuthError, Result};

pub struct CredentialStore;

impl CredentialStore {
    const ATTR_KEY: &str = "username";
    /// Save the token. If the system keyring fails, throw an error directly and never proceed with any subsequent persistence.
    pub async fn set(uuid: Uuid, tokens: &MicrosoftTokenBundle) -> Result<()> {
        // Store as `Secret::text` (String) rather than `Secret::blob` (`Vec<u8>`).
        // Both are encrypted at rest by the underlying keyring/portal; using text only sets
        // the appropriate MIME type so the JSON remains human-readable in tools like Seahorse
        // instead of appearing as an opaque binary blob.
        let payload = serde_json::to_string(tokens)?;
        let label = format!("Adwaita Craft Launcher ({uuid})");
        keyring::set_secret(&label, Self::ATTR_KEY, &uuid.to_string(), &payload).await?;

        Ok(())
    }
    /// Get the token.
    pub async fn get(uuid: Uuid) -> Result<MicrosoftTokenBundle> {
        let bytes = keyring::get_secret(Self::ATTR_KEY, &uuid.to_string())
            .await?
            .ok_or(AuthError::CredentialNotFound)?;

        Ok(serde_json::from_slice(&bytes)?)
    }

    pub async fn delete(uuid: Uuid) -> Result<()> {
        keyring::delete_secret(Self::ATTR_KEY, &uuid.to_string()).await?;
        Ok(())
    }
}
