use crate::error::{AppError, AppResult};
use base64::{Engine as _, engine::general_purpose};
use moka::sync::Cache;
use sha2::{Digest, Sha256};
use std::{sync::LazyLock, time::Duration};

/// Passwords verified in the last minutes. Clients such as QGIS send Basic
/// credentials with every tile, and Argon2 is slow on purpose. Entries depend
/// on the stored hash (salt included), so changing a password voids them.
static VERIFIED: LazyLock<Cache<[u8; 32], ()>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(10_000)
        .time_to_live(Duration::from_secs(5 * 60))
        .build()
});

fn verification_key(stored_hash: &str, password: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(stored_hash)
        .chain_update([0])
        .chain_update(password)
        .finalize()
        .into()
}

/// Whether `password` was verified against `stored_hash` recently.
pub fn recently_verified(stored_hash: &str, password: &str) -> bool {
    VERIFIED.contains_key(&verification_key(stored_hash, password))
}

/// Call only after a full Argon2 check succeeded.
pub fn remember_verified(stored_hash: &str, password: &str) {
    VERIFIED.insert(verification_key(stored_hash, password), ());
}

pub fn decode_basic_auth(base64_string: &str) -> AppResult<(String, String)> {
    let parts: Vec<&str> = base64_string.splitn(2, ' ').collect();

    if parts.len() != 2 || parts[0] != "Basic" {
        return Err(AppError::BasicAuthError(
            "Invalid Basic Authentication format".to_string(),
        ));
    }

    let decoded_bytes = general_purpose::STANDARD
        .decode(parts[1])
        .map_err(|_| AppError::BasicAuthError("Failed to decode Base64".to_string()))?;

    let decoded_str = String::from_utf8(decoded_bytes)
        .map_err(|_| AppError::BasicAuthError("Failed to convert to UTF-8".to_string()))?;

    let auth_parts: Vec<&str> = decoded_str.splitn(2, ':').collect();

    if auth_parts.len() != 2 {
        return Err(AppError::BasicAuthError(
            "Invalid username:password format".to_string(),
        ));
    }

    Ok((auth_parts[0].to_string(), auth_parts[1].to_string()))
}
