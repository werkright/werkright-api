//! Mails to users are written by the website (`POST /api/email`), so wording, links and look are the site's own. The
//! API decides what a mail says and sends it.

use crate::services::contract::DeclarationMail;
use crate::services::users::plan::PlanMail;
use crate::services::users::search_mail::SavedSearchMail;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// One mail the website writes, by kind.
#[derive(Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Email {
    SavedSearch(SavedSearchMail),
    PlanStarted(PlanMail),
    Declaration(DeclarationMail),
}

/// A mail as the website wrote it.
#[derive(Deserialize, ToSchema)]
pub struct RenderedMail {
    pub subject: String,
    pub html: String,
}

/// Asks the website to write a mail.
pub async fn render(http: &reqwest::Client, email: &Email) -> reqwest::Result<RenderedMail> {
    let web = std::env::var("WR_WEB_URL").unwrap_or_else(|_| "http://werkright-web:3000".into());
    http.post(format!("{web}/api/email")).json(email).send().await?.error_for_status()?.json().await
}
