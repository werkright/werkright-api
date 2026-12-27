//! A mail when a source turns broken or stale and when it recovers, one digest per check, each change once.

use crate::error::ApiResult;
use crate::services::sources::{reports, runs};
use chrono::Utc;
use entity::source_alert;
use lettre::message::{Mailbox, MessageBuilder};
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::extension::ClientId;
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use oauth2::CsrfToken;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveValue::Set, DatabaseConnection, EntityTrait};
use std::collections::HashMap;
use werkright_core::run::{FLOW_PREFIX, Health};

pub struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    to: Mailbox,
}

impl Mailer {
    /// `WR_SMTP_HOST`, `WR_SMTP_USER` (also the sender), `WR_SMTP_PASSWORD`, `WR_ALERT_TO` (the sender when unset).
    pub fn from_env() -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let (host, user, password) = (var("WR_SMTP_HOST")?, var("WR_SMTP_USER")?, var("WR_SMTP_PASSWORD")?);
        let from: Mailbox = user.parse().ok()?;
        let to = var("WR_ALERT_TO").and_then(|t| t.parse().ok()).unwrap_or_else(|| from.clone());
        let transport = AsyncSmtpTransport::<Tokio1Executor>::relay(&host).ok()?.credentials(Credentials::new(user, password)).hello_name(ClientId::Domain(from.email.domain().into())).build();
        Some(Self { transport, from, to })
    }
}

impl Mailer {
    /// A mail from the site's address with an id of its own, a mail without one looks like spam.
    fn letter(&self) -> MessageBuilder {
        let id = format!("<{}.{}@{}>", Utc::now().timestamp_micros(), CsrfToken::new_random().secret(), self.from.email.domain());
        Message::builder().from(self.from.clone()).message_id(Some(id))
    }

    /// A plain mail to whoever gets the alerts.
    pub async fn note(&self, subject: &str, body: String) -> Result<(), String> {
        let mail = self.letter().to(self.to.clone()).subject(subject).header(ContentType::TEXT_PLAIN).body(body).map_err(|e| e.to_string())?;
        self.transport.send(mail).await.map(|_| ()).map_err(|e| e.to_string())
    }

    /// One HTML mail from the site's address to a user.
    pub async fn send_to(&self, to: &str, subject: &str, html: String) -> Result<(), String> {
        let to: Mailbox = to.parse().map_err(|e| format!("{e}"))?;
        let mail =
            self.letter().to(to).subject(subject).header(ContentType::TEXT_HTML).body(html).map_err(|e| e.to_string())?;
        self.transport.send(mail).await.map(|_| ()).map_err(|e| e.to_string())
    }

    /// A visitor's message to the site's own mailbox, an answer goes to the visitor.
    pub async fn forward(&self, reply_to: Address, subject: &str, text: String) -> Result<(), String> {
        let mail = self.letter()
            .to(self.from.clone())
            .reply_to(Mailbox::new(None, reply_to))
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(text)
            .map_err(|e| e.to_string())?;
        self.transport.send(mail).await.map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Compares every source's health with the one last told and mails the changes that need someone or end that need,
/// together with new reports from users.
/// Returns how many changes were found.
pub async fn check(db: &DatabaseConnection, mailer: Option<&Mailer>) -> ApiResult<usize> {
    let told: HashMap<String, String> = source_alert::Entity::find().all(db).await?.into_iter().map(|a| (a.source_id, a.health)).collect();
    let mut lines = Vec::new();
    let mut changed = Vec::new();
    for h in runs::health(db).await? {
        // A wall neither breaks a form nor proves it works, what was told last stays.
        if h.health == Health::Blocked {
            continue;
        }
        let before = told.get(&h.source).map(String::as_str);
        if before == Some(h.health.name()) {
            continue;
        }
        let was_alarming = matches!(before, Some("broken" | "stale"));
        if h.health.alarming() {
            let since = h.last_ok_at.map_or("never ok in 7 days".to_string(), |t| format!("last ok {}", t.format("%Y-%m-%d %H:%M UTC")));
            lines.push(format!("{} is {} ({since}): {}", h.source, h.health.name(), h.last_problem.as_deref().unwrap_or("no runs")));
        } else if was_alarming {
            lines.push(if h.source.starts_with(FLOW_PREFIX) {
                format!("{} recovered, its application form was read again", h.source)
            } else {
                format!("{} recovered, {} jobs and {} kept in its last run", h.source, h.last_jobs, h.last_kept)
            });
        }
        changed.push(source_alert::ActiveModel { source_id: Set(h.source), health: Set(h.health.name().to_string()), changed_at: Set(Utc::now().into()) });
    }
    let found = changed.len();
    if !changed.is_empty() {
        source_alert::Entity::insert_many(changed)
            .on_conflict(OnConflict::column(source_alert::Column::SourceId).update_columns([source_alert::Column::Health, source_alert::Column::ChangedAt]).to_owned())
            .exec(db)
            .await?;
    }
    lines.extend(reports::news(db).await?);
    if !lines.is_empty() {
        send(mailer, &lines).await;
    }
    Ok(found)
}

async fn send(mailer: Option<&Mailer>, lines: &[String]) {
    let body = format!("{}\n\nwerkright-sync health shows every source.\n", lines.join("\n"));
    let Some(m) = mailer else {
        tracing::warn!("source health changed, no mailer configured (WR_SMTP_*):\n{body}");
        return;
    };
    let names: Vec<&str> = lines.iter().map(|l| l.split(' ').next().unwrap_or_default()).collect();
    let subject = match names.len() {
        n if n > 5 => format!("werkright sources: {} and {} more", names[..3].join(", "), n - 3),
        _ => format!("werkright sources: {}", names.join(", ")),
    };
    let mail = match m.letter().to(m.to.clone()).subject(subject).body(body) {
        Ok(mail) => mail,
        Err(e) => return tracing::error!("health mail not built: {e}"),
    };
    if let Err(e) = m.transport.send(mail).await {
        tracing::error!("health mail not sent: {e}");
    }
}
