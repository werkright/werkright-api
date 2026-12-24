//! Cancellations and withdrawals anyone can declare on the website without signing in, as German law asks (BGB 312k and
//! 356a). Each is confirmed by mail at once and kept in the site's own mailbox, nowhere else.

use crate::error::{ApiError, ApiResult};
use crate::services::contact;
use crate::services::email::{self, Email};
use crate::services::sources::alerts::Mailer;
use crate::services::users::plan;
use chrono::{DateTime, Utc};
use entity::user;
use lettre::Address;
use sea_orm::sea_query::{Expr, ExprTrait, Func};
use sea_orm::{DatabaseConnection, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const FIELD_LIMIT: usize = 200;
const REASON_LIMIT: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeclarationKind {
    Cancel,
    Withdraw,
}

#[derive(Deserialize, ToSchema)]
pub struct DeclarationInput {
    pub kind: DeclarationKind,
    /// `de` or `en`, the confirmation's language.
    pub locale: String,
    pub name: String,
    /// Where the confirmation goes, the account's address when there is one.
    pub email: String,
    /// The contract as the person names it.
    pub contract: String,
    /// Why, for a cancellation for cause.
    pub reason: Option<String>,
    /// When a cancellation takes effect as the person wishes it, the next possible day when left out.
    pub ends: Option<String>,
    /// The visitor's address as the website saw it, only to limit how often one writes.
    pub visitor: String,
}

/// What the confirmation repeats.
#[derive(Serialize, ToSchema)]
pub struct DeclarationMail {
    pub locale: String,
    pub declared: DeclarationKind,
    pub name: String,
    pub email: String,
    pub contract: String,
    pub reason: Option<String>,
    pub ends: Option<String>,
    pub received_at: DateTime<Utc>,
}

fn checked(text: &str, limit: usize) -> ApiResult<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > limit {
        return Err(ApiError::BadRequest(format!("every field must have 1 to {limit} characters")));
    }
    Ok(text.to_string())
}

pub async fn declare(db: &DatabaseConnection, http: &reqwest::Client, input: DeclarationInput) -> ApiResult<()> {
    let optional = |text: Option<String>, limit| text.filter(|t| !t.trim().is_empty()).map(|t| checked(&t, limit)).transpose();
    let mail = DeclarationMail {
        locale: if input.locale == "de" { "de" } else { "en" }.into(),
        declared: input.kind,
        name: checked(&input.name, FIELD_LIMIT)?,
        email: checked(&input.email, FIELD_LIMIT)?,
        contract: checked(&input.contract, FIELD_LIMIT)?,
        reason: optional(input.reason, REASON_LIMIT)?,
        ends: optional(input.ends, FIELD_LIMIT)?,
        received_at: Utc::now(),
    };
    let from: Address = mail.email.parse().map_err(|_| ApiError::BadRequest("email is not an address".into()))?;
    let mailer = Mailer::from_env().ok_or(ApiError::Unavailable)?;
    contact::admit(&input.visitor)?;
    let failed = |what: &str, e: String| {
        tracing::error!("{what} of a declaration failed: {e}");
        ApiError::Unavailable
    };
    // A plain cancellation of an account's plan needs nobody. The person can take it back while the month runs.
    let done = mail.declared == DeclarationKind::Cancel && mail.reason.is_none() && mail.ends.is_none() && end_plan(db, http, &mail.email).await;
    let subject = match mail.declared {
        DeclarationKind::Cancel if done => "Kündigung, schon ausgeführt",
        DeclarationKind::Cancel => "Kündigung, bitte ausführen",
        DeclarationKind::Withdraw => "Widerruf, bitte beenden und erstatten",
    };
    let record = serde_json::to_string_pretty(&mail).map_err(|e| failed("the record", e.to_string()))?;
    mailer.forward(from, subject, record).await.map_err(|e| failed("the record", e))?;
    let to = mail.email.clone();
    let rendered = email::render(http, &Email::Declaration(mail)).await.map_err(|e| failed("the confirmation", e.to_string()))?;
    mailer.send_to(&to, &rendered.subject, rendered.html).await.map_err(|e| failed("the confirmation", e))
}

async fn end_plan(db: &DatabaseConnection, http: &reqwest::Client, email: &str) -> bool {
    let same = Expr::expr(Func::lower(Expr::col(user::Column::Email))).eq(email.to_lowercase());
    match user::Entity::find().filter(same).one(db).await {
        Ok(Some(user)) => plan::end(db, http, user.id, true).await.is_ok(),
        _ => false,
    }
}
