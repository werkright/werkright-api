//! Messages from the website's contact form, forwarded to the site's own mailbox and stored nowhere else.

use crate::error::{ApiError, ApiResult};
use crate::services::sources::alerts::Mailer;
use lettre::Address;
use serde::Deserialize;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

const HOUR: Duration = Duration::from_secs(3600);
const PER_VISITOR: usize = 3;
const PER_HOUR: usize = 60;
const MESSAGE_LIMIT: usize = 5000;

#[derive(Deserialize, ToSchema)]
pub struct ContactInput {
    /// Where the answer goes.
    pub email: String,
    pub message: String,
    /// The visitor's address as the website saw it, only to limit how often one writes.
    pub visitor: String,
}

/// Who wrote within the last hour, in memory only.
static SENT: LazyLock<Mutex<Vec<(String, Instant)>>> = LazyLock::new(Mutex::default);

/// Lets a visitor write a few times an hour, declarations count too.
pub fn admit(visitor: &str) -> ApiResult<()> {
    let mut sent = SENT.lock().unwrap_or_else(PoisonError::into_inner);
    sent.retain(|(_, at)| at.elapsed() < HOUR);
    if sent.len() >= PER_HOUR || sent.iter().filter(|(v, _)| v == visitor).count() >= PER_VISITOR {
        return Err(ApiError::TooManyRequests);
    }
    sent.push((visitor.to_string(), Instant::now()));
    Ok(())
}

pub async fn send(input: ContactInput) -> ApiResult<()> {
    let message = input.message.trim();
    if message.is_empty() || message.chars().count() > MESSAGE_LIMIT {
        return Err(ApiError::BadRequest(format!("message must have 1 to {MESSAGE_LIMIT} characters")));
    }
    let from: Address = input.email.trim().parse().map_err(|_| ApiError::BadRequest("email is not an address".into()))?;
    let mailer = Mailer::from_env().ok_or(ApiError::Unavailable)?;
    admit(&input.visitor)?;
    mailer.forward(from, "Kontaktformular", message.to_string()).await.map_err(|e| {
        tracing::error!("contact message not sent: {e}");
        ApiError::Unavailable
    })
}
