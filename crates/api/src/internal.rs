use crate::AppState;
use crate::error::ApiError;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use sha2::{Digest, Sha256};

pub const HEADER: &str = "x-internal-token";

/// `INTERNAL_TOKEN`, trimmed. Unset turns every internal route into a 404.
pub fn token_from_env() -> Option<String> {
    std::env::var("INTERNAL_TOKEN").ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

// Hashing first makes the comparison length independent as well as constant time.
fn same_secret(a: &str, b: &str) -> bool {
    let (x, y) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

/// A caller holding the internal token, today only werkright-sync.
pub struct Internal;

impl FromRequestParts<AppState> for Internal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let Some(expected) = state.internal_token.as_deref() else { return Err(ApiError::NotFound) };
        let given = parts.headers.get(HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if same_secret(given, expected) { Ok(Self) } else { Err(ApiError::Unauthorized) }
    }
}
