use crate::AppState;
use crate::error::ApiError;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use subtle::ConstantTimeEq;

pub const HEADER: &str = "x-internal-token";

/// `INTERNAL_TOKEN`, trimmed. Unset turns every internal route into a 404.
pub fn token_from_env() -> Option<String> {
    std::env::var("INTERNAL_TOKEN").ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// A caller holding the internal token, today only werkright-sync.
pub struct Internal;

impl FromRequestParts<AppState> for Internal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let Some(expected) = state.internal_token.as_deref() else {
            return Err(ApiError::NotFound);
        };
        let given = parts.headers.get(HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if bool::from(given.as_bytes().ct_eq(expected.as_bytes())) { Ok(Self) } else { Err(ApiError::Unauthorized) }
    }
}
