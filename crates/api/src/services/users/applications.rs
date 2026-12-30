//! The application tracker: the user's applications and enquiries with a timeline of events, kept by hand on the
//! website or by the user's agent (`origin`). An application may point at a listed job or stand on its own.

use crate::error::{ApiError, ApiResult};
use crate::services::jobs::{Job, cards, hide_mail, markets};
use crate::services::logos;
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use entity::{application, application_event, job};
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait, TransactionTrait};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use utoipa::ToSchema;

/// Stage of one application, in the order an application moves through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApplicationStatus {
    /// Prepared, nothing was sent.
    Draft,
    /// An enquiry from a recruiter or employer, not answered yet.
    Received,
    Applied,
    /// The employer or recruiter answered.
    InContact,
    Interviewing,
    Offer,
    Accepted,
    Rejected,
    Withdrawn,
    Archived,
}

/// Whether the user applied or was approached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Outbound,
    Inbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Draft,
    Received,
    Applied,
    /// A mail or message from the employer or recruiter.
    MessageIn,
    /// A mail or message the user sent.
    MessageOut,
    Interview,
    Offer,
    Accepted,
    Rejected,
    Withdrawn,
    Note,
}

/// Who wrote a record: the user on the website or their agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    User,
    Agent,
}

impl ApplicationStatus {
    /// The step a stage set by hand records, none for archiving.
    fn event(self) -> Option<EventKind> {
        match self {
            ApplicationStatus::Draft => Some(EventKind::Draft),
            ApplicationStatus::Received => Some(EventKind::Received),
            ApplicationStatus::Applied => Some(EventKind::Applied),
            ApplicationStatus::InContact => Some(EventKind::MessageIn),
            ApplicationStatus::Interviewing => Some(EventKind::Interview),
            ApplicationStatus::Offer => Some(EventKind::Offer),
            ApplicationStatus::Accepted => Some(EventKind::Accepted),
            ApplicationStatus::Rejected => Some(EventKind::Rejected),
            ApplicationStatus::Withdrawn => Some(EventKind::Withdrawn),
            ApplicationStatus::Archived => None,
        }
    }
}

impl EventKind {
    /// The stage an event moves its application to, if it moves it at all.
    fn status(self) -> Option<ApplicationStatus> {
        match self {
            EventKind::Draft => Some(ApplicationStatus::Draft),
            EventKind::Received => Some(ApplicationStatus::Received),
            EventKind::Applied | EventKind::MessageOut => Some(ApplicationStatus::Applied),
            EventKind::MessageIn => Some(ApplicationStatus::InContact),
            EventKind::Interview => Some(ApplicationStatus::Interviewing),
            EventKind::Offer => Some(ApplicationStatus::Offer),
            EventKind::Accepted => Some(ApplicationStatus::Accepted),
            EventKind::Rejected => Some(ApplicationStatus::Rejected),
            EventKind::Withdrawn => Some(ApplicationStatus::Withdrawn),
            EventKind::Note => None,
        }
    }
}

/// An application as the tracker lists it.
#[derive(Serialize, ToSchema)]
pub struct Application {
    pub id: i64,
    /// The listed job, none for a job werkright does not list or one that is gone.
    pub job: Option<Job>,
    pub direction: Direction,
    pub status: ApplicationStatus,
    pub title: String,
    pub company: Option<String>,
    /// The company's logo at `/logos/{hash}.png`, also without a listed job.
    pub logo: Option<String>,
    pub url: Option<String>,
    /// Where the job was found or the enquiry came from, a site's host name.
    pub source: Option<String>,
    pub location: Option<String>,
    pub contract: Option<String>,
    /// Pay or rate as agreed or asked, free text.
    pub pay_text: Option<String>,
    pub applied_at: Option<NaiveDate>,
    pub follow_up: Option<NaiveDate>,
    pub note: String,
    /// The agent's own id of this application, unique per user.
    pub external_ref: Option<String>,
    pub created_at: DateTime<FixedOffset>,
    pub updated_at: DateTime<FixedOffset>,
    /// The newest event.
    pub last_event: Option<Event>,
    pub events: u64,
}

#[derive(Serialize, ToSchema)]
pub struct ApplicationDetail {
    #[serde(flatten)]
    pub application: Application,
    /// Oldest first.
    pub timeline: Vec<Event>,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct Event {
    pub id: i64,
    pub at: DateTime<FixedOffset>,
    pub kind: EventKind,
    pub text: String,
    pub origin: Origin,
    pub external_ref: Option<String>,
}

/// A new application or the new state of one. With `job_id` the title and company default to the job's. An
/// `external_ref` the user already has, or a `job_id` already tracked, updates that application instead.
#[derive(Deserialize, ToSchema)]
pub struct ApplicationInput {
    pub job_id: Option<i64>,
    pub direction: Option<Direction>,
    /// Defaults to applied, or received for an enquiry.
    pub status: Option<ApplicationStatus>,
    pub title: Option<String>,
    pub company: Option<String>,
    pub url: Option<String>,
    pub source: Option<String>,
    pub location: Option<String>,
    pub contract: Option<String>,
    pub pay_text: Option<String>,
    pub applied_at: Option<NaiveDate>,
    pub follow_up: Option<NaiveDate>,
    pub note: Option<String>,
    pub external_ref: Option<String>,
}

/// One event. An `external_ref` (a hash of a mail's Message-ID, the agent's id of the event) is kept once per
/// application, so sending the same event again changes nothing.
#[derive(Deserialize, ToSchema)]
pub struct EventInput {
    pub at: DateTime<FixedOffset>,
    pub kind: EventKind,
    #[serde(default)]
    pub text: String,
    pub external_ref: Option<String>,
}

/// One application with its events, for the agent's bulk sync.
#[derive(Deserialize, ToSchema)]
pub struct SyncItem {
    #[serde(flatten)]
    pub application: ApplicationInput,
    #[serde(default)]
    pub events: Vec<EventInput>,
}

#[derive(Serialize, ToSchema)]
pub struct Synced {
    pub id: i64,
    pub external_ref: Option<String>,
    /// Events new to the application.
    pub added: u64,
}

const MAX_TEXT: usize = 4000;
const MAX_FIELD: usize = 500;
const MAX_SYNC: usize = 500;

fn name<T: Serialize>(value: T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

fn parse<T: DeserializeOwned>(text: &str, fallback: T) -> T {
    serde_json::from_value(serde_json::Value::String(text.into())).unwrap_or(fallback)
}

fn field(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().chars().take(MAX_FIELD).collect::<String>()).filter(|v| !v.is_empty())
}

/// A web address, anything else ("javascript:") must never become a link.
fn link(value: Option<String>) -> Option<String> {
    field(value).filter(|url| ["http://", "https://"].iter().any(|scheme| url.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme))))
}

fn event(e: application_event::Model) -> Event {
    Event { id: e.id, at: e.at, kind: parse(&e.kind, EventKind::Note), text: e.text, origin: parse(&e.origin, Origin::User), external_ref: e.external_ref }
}

fn shaped(a: application::Model, job: Option<Job>, last_event: Option<Event>, events: u64) -> Application {
    Application {
        id: a.id,
        logo: logos::of_application(a.url.as_deref(), a.source.as_deref(), a.company.as_deref()).or_else(|| job.as_ref()?.logo.clone()),
        job,
        direction: parse(&a.direction, Direction::Outbound),
        status: parse(&a.status, ApplicationStatus::Applied),
        title: a.title,
        company: a.company,
        url: a.url,
        source: a.source,
        location: a.location,
        contract: a.contract,
        pay_text: a.pay_text,
        applied_at: a.applied_at,
        follow_up: a.follow_up,
        note: a.note,
        external_ref: a.external_ref,
        created_at: a.created_at,
        updated_at: a.updated_at,
        last_event,
        events,
    }
}

/// The jobs the user tracks, each as the lead ad of its group.
pub async fn leads(db: &DatabaseConnection, user_id: i64) -> ApiResult<HashSet<i64>> {
    let tracked = application::Entity::find().select_only().column(application::Column::JobId).filter(application::Column::UserId.eq(user_id)).filter(application::Column::JobId.is_not_null());
    let jobs: Vec<(i64, Option<i64>)> =
        job::Entity::find().select_only().columns([job::Column::Id, job::Column::DupOf]).filter(job::Column::Id.in_subquery(tracked.into_query())).into_tuple().all(db).await?;
    Ok(jobs.into_iter().map(|(id, lead)| lead.unwrap_or(id)).collect())
}

/// Applications with their timelines, the one with the newest step first. A note is no step.
pub async fn list(db: &DatabaseConnection, user_id: i64) -> ApiResult<Vec<ApplicationDetail>> {
    let rows = application::Entity::find().filter(application::Column::UserId.eq(user_id)).all(db).await?;
    let ids: Vec<i64> = rows.iter().map(|a| a.id).collect();
    let mut jobs = cards(db, &rows.iter().filter_map(|a| a.job_id).collect::<Vec<_>>(), None, &markets(), false).await?;
    let events = application_event::Entity::find()
        .filter(application_event::Column::ApplicationId.is_in(ids))
        .order_by_asc(application_event::Column::At)
        .order_by_asc(application_event::Column::Id)
        .all(db)
        .await?;
    let mut timelines: HashMap<i64, Vec<Event>> = HashMap::new();
    for e in events {
        timelines.entry(e.application_id).or_default().push(event(e));
    }
    let mut all: Vec<ApplicationDetail> = rows
        .into_iter()
        .map(|a| {
            let job = a.job_id.and_then(|id| jobs.remove(&id));
            let timeline = timelines.remove(&a.id).unwrap_or_default();
            ApplicationDetail { application: shaped(a, job, timeline.last().cloned(), timeline.len() as u64), timeline }
        })
        .collect();
    all.sort_by_key(|a| {
        let step = a.timeline.iter().rev().find(|e| e.kind != EventKind::Note).map_or(a.application.created_at, |e| e.at);
        std::cmp::Reverse((step, a.application.id))
    });
    Ok(all)
}

async fn own(db: &impl sea_orm::ConnectionTrait, user_id: i64, id: i64) -> ApiResult<application::Model> {
    application::Entity::find_by_id(id).filter(application::Column::UserId.eq(user_id)).one(db).await?.ok_or(ApiError::NotFound)
}

pub async fn get(db: &DatabaseConnection, user_id: i64, id: i64) -> ApiResult<ApplicationDetail> {
    let a = own(db, user_id, id).await?;
    let job = match a.job_id {
        Some(job_id) => cards(db, &[job_id], None, &markets(), false).await?.remove(&job_id),
        None => None,
    };
    let timeline: Vec<Event> = application_event::Entity::find()
        .filter(application_event::Column::ApplicationId.eq(id))
        .order_by_asc(application_event::Column::At)
        .order_by_asc(application_event::Column::Id)
        .all(db)
        .await?
        .into_iter()
        .map(event)
        .collect();
    let events = timeline.len() as u64;
    Ok(ApplicationDetail { application: shaped(a, job, timeline.last().cloned(), events), timeline })
}

/// Creates the application, or updates the one with the same `external_ref` or `job_id`. Fields left out keep their
/// value on an update. A new one without a date was sent today, unless its steps follow and say when. Returns the id.
pub async fn upsert(db: &impl sea_orm::ConnectionTrait, user_id: i64, input: ApplicationInput, steps_follow: bool) -> ApiResult<i64> {
    let job_id = match input.job_id {
        Some(id) => Some(job::Entity::find_by_id(id).one(db).await?.ok_or_else(|| ApiError::BadRequest(format!("no job {id}")))?),
        None => None,
    };
    let external_ref = field(input.external_ref);
    let mut existing = None;
    if let Some(r) = &external_ref {
        existing = application::Entity::find().filter(application::Column::UserId.eq(user_id)).filter(application::Column::ExternalRef.eq(r.clone())).one(db).await?;
    }
    if existing.is_none()
        && let Some(j) = &job_id
    {
        existing = application::Entity::find().filter(application::Column::UserId.eq(user_id)).filter(application::Column::JobId.eq(j.id)).one(db).await?;
    }
    let now = Utc::now().fixed_offset();
    let set = |v: Option<String>| v.map_or(NotSet, |v| Set(Some(v)));
    let mut row = match &existing {
        Some(a) => application::ActiveModel { id: Set(a.id), ..Default::default() },
        None => {
            let direction = input.direction.unwrap_or(Direction::Outbound);
            let title = field(input.title.clone()).or_else(|| job_id.as_ref().map(|j| hide_mail(&j.title))).ok_or_else(|| ApiError::BadRequest("title or job_id needed".into()))?;
            let status = input.status.unwrap_or(if direction == Direction::Inbound { ApplicationStatus::Received } else { ApplicationStatus::Applied });
            application::ActiveModel {
                user_id: Set(user_id),
                direction: Set(name(direction)),
                status: Set(name(status)),
                title: Set(title),
                company: Set(job_id.as_ref().and_then(|j| j.company.clone())),
                url: Set(job_id.as_ref().map(|j| j.url.clone())),
                applied_at: Set((direction == Direction::Outbound && status != ApplicationStatus::Draft && !steps_follow).then(|| now.date_naive())),
                created_at: Set(now),
                ..Default::default()
            }
        }
    };
    if let Some(j) = &job_id {
        row.job_id = Set(Some(j.id));
    }
    if existing.is_some() {
        if let Some(d) = input.direction {
            row.direction = Set(name(d));
        }
        if let Some(s) = input.status {
            row.status = Set(name(s));
        }
        if let Some(t) = field(input.title) {
            row.title = Set(t);
        }
    }
    if let Some(c) = field(input.company) {
        row.company = Set(Some(c));
    }
    if let Some(u) = link(input.url) {
        row.url = Set(Some(u));
    }
    if let Some(s) = field(input.source) {
        row.source = Set(Some(s));
    }
    row.location = set(field(input.location));
    row.contract = set(field(input.contract));
    row.pay_text = set(field(input.pay_text));
    if let Some(d) = input.applied_at {
        row.applied_at = Set(Some(d));
    }
    if let Some(d) = input.follow_up {
        row.follow_up = Set(Some(d));
    }
    if let Some(n) = input.note {
        row.note = Set(n.chars().take(MAX_TEXT).collect());
    }
    if external_ref.is_some() {
        row.external_ref = Set(external_ref);
    }
    row.updated_at = Set(now);
    let saved = if existing.is_some() { row.update(db).await? } else { row.insert(db).await? };
    Ok(saved.id)
}

/// The fields to change: a field left out keeps its value, `null` clears it.
#[derive(Deserialize, ToSchema)]
pub struct ApplicationPatch {
    pub direction: Option<Direction>,
    pub status: Option<ApplicationStatus>,
    pub title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub company: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub url: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub source: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub location: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub contract: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub pay_text: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub applied_at: Option<Option<NaiveDate>>,
    #[serde(default, deserialize_with = "present")]
    pub follow_up: Option<Option<NaiveDate>>,
    pub note: Option<String>,
}

/// A field that is in the body, `null` included.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// A stage set by hand also becomes a step of the timeline, so the timeline tells the whole story.
pub async fn patch(db: &DatabaseConnection, user_id: i64, id: i64, p: ApplicationPatch, origin: Origin) -> ApiResult<()> {
    let current = own(db, user_id, id).await?;
    if let Some(status) = p.status.filter(|s| name(*s) != current.status)
        && let Some(kind) = status.event()
    {
        let now = Utc::now().fixed_offset();
        application_event::ActiveModel {
            application_id: Set(id),
            at: Set(now),
            kind: Set(name(kind)),
            origin: Set(name(origin)),
            ..Default::default()
        }
        .insert(db)
        .await?;
    }
    let text = |v: Option<Option<String>>| v.map_or(NotSet, |v| Set(field(v)));
    let mut row = application::ActiveModel {
        id: Set(id),
        company: text(p.company),
        url: p.url.map_or(NotSet, |url| Set(link(url))),
        source: text(p.source),
        location: text(p.location),
        contract: text(p.contract),
        pay_text: text(p.pay_text),
        applied_at: p.applied_at.map_or(NotSet, Set),
        follow_up: p.follow_up.map_or(NotSet, Set),
        updated_at: Set(Utc::now().fixed_offset()),
        ..Default::default()
    };
    if let Some(d) = p.direction {
        row.direction = Set(name(d));
    }
    if let Some(s) = p.status {
        row.status = Set(name(s));
        if s == ApplicationStatus::Applied && current.applied_at.is_none() && p.applied_at.is_none() {
            row.applied_at = Set(Some(Utc::now().date_naive()));
        }
    }
    if let Some(t) = field(p.title) {
        row.title = Set(t);
    }
    if let Some(n) = p.note {
        row.note = Set(n.chars().take(MAX_TEXT).collect());
    }
    row.update(db).await?;
    Ok(())
}

/// Gives an application without steps its first one: prepared as a draft, applied on its application day, or the enquiry received when it
/// was entered. A day alone counts as noon, today's never lies ahead of the entry. Callers that bring their own steps (the browser's import, the agent's sync) skip it.
pub async fn first_step(db: &impl sea_orm::ConnectionTrait, id: i64) -> ApiResult<()> {
    let a = application::Entity::find_by_id(id).one(db).await?.ok_or(ApiError::NotFound)?;
    let has_steps = application_event::Entity::find().filter(application_event::Column::ApplicationId.eq(id)).one(db).await?.is_some();
    if has_steps {
        return Ok(());
    }
    let inbound = parse(&a.direction, Direction::Outbound) == Direction::Inbound;
    let at = match a.applied_at.filter(|_| !inbound) {
        Some(day) => day.and_hms_opt(12, 0, 0).map_or(a.created_at, |t| t.and_utc().fixed_offset().min(a.created_at)),
        None => a.created_at,
    };
    let kind = match parse(&a.status, ApplicationStatus::Applied) {
        ApplicationStatus::Draft => EventKind::Draft,
        _ if inbound => EventKind::Received,
        _ => EventKind::Applied,
    };
    application_event::ActiveModel { application_id: Set(id), at: Set(at), kind: Set(name(kind)), origin: Set(name(Origin::User)), ..Default::default() }.insert(db).await?;
    Ok(())
}

pub async fn delete(db: &DatabaseConnection, user_id: i64, id: i64) -> ApiResult<()> {
    application::Entity::delete_many().filter(application::Column::Id.eq(id)).filter(application::Column::UserId.eq(user_id)).exec(db).await?;
    Ok(())
}

/// The stage after these steps in their order. A later one only moves it on, except an interview or offer after a rejection.
fn stage_after(start: ApplicationStatus, steps: impl Iterator<Item = ApplicationStatus>) -> ApplicationStatus {
    let closed = |s| matches!(s, ApplicationStatus::Rejected | ApplicationStatus::Withdrawn);
    steps.fold(start, |now, next| if next > now || (closed(now) && next >= ApplicationStatus::Interviewing) { next } else { now })
}

/// Adds events, each `external_ref` once, and moves the application on by the new ones that are later than all it had.
/// Returns how many were new.
pub async fn add_events(db: &impl sea_orm::ConnectionTrait, user_id: i64, id: i64, events: Vec<EventInput>, origin: Origin) -> ApiResult<u64> {
    let a = own(db, user_id, id).await?;
    let known_until: Option<DateTime<FixedOffset>> = application_event::Entity::find()
        .select_only()
        .column(application_event::Column::At)
        .filter(application_event::Column::ApplicationId.eq(id))
        .filter(application_event::Column::Kind.is_not_in([name(EventKind::Note), name(EventKind::Draft)]))
        .order_by_desc(application_event::Column::At)
        .into_tuple()
        .one(db)
        .await?;
    let mut added = 0;
    let mut steps = Vec::new();
    for e in events {
        let step = (e.at, e.kind);
        let row = application_event::ActiveModel {
            application_id: Set(id),
            at: Set(e.at),
            kind: Set(name(e.kind)),
            text: Set(e.text.chars().take(MAX_TEXT).collect()),
            origin: Set(name(origin)),
            external_ref: Set(field(e.external_ref)),
            ..Default::default()
        };
        let result = application_event::Entity::insert(row)
            .on_conflict(
                OnConflict::columns([application_event::Column::ApplicationId, application_event::Column::ExternalRef])
                    .target_and_where(application_event::Column::ExternalRef.is_not_null())
                    .do_nothing()
                    .to_owned(),
            )
            .exec_without_returning(db)
            .await?;
        added += result;
        if result > 0 && !matches!(step.1, EventKind::Note | EventKind::Draft) && known_until.is_none_or(|at| step.0 >= at) {
            steps.push(step);
        }
    }
    steps.sort_by_key(|(at, _)| *at);
    let current = parse(&a.status, ApplicationStatus::Applied);
    let mut row = application::ActiveModel { id: Set(id), updated_at: Set(Utc::now().fixed_offset()), ..Default::default() };
    let next = stage_after(current, steps.iter().filter_map(|(_, kind)| kind.status()));
    if next > current && current != ApplicationStatus::Archived {
        row.status = Set(name(next));
    }
    if a.applied_at.is_none() {
        let applied: Option<DateTime<FixedOffset>> = application_event::Entity::find()
            .select_only()
            .column(application_event::Column::At)
            .filter(application_event::Column::ApplicationId.eq(id))
            .filter(application_event::Column::Kind.eq(name(EventKind::Applied)))
            .order_by_asc(application_event::Column::At)
            .into_tuple()
            .one(db)
            .await?;
        if let Some(at) = applied {
            row.applied_at = Set(Some(at.date_naive()));
        }
    }
    row.update(db).await?;
    Ok(added)
}

pub async fn delete_event(db: &DatabaseConnection, user_id: i64, id: i64, event_id: i64) -> ApiResult<()> {
    own(db, user_id, id).await?;
    application_event::Entity::delete_many().filter(application_event::Column::Id.eq(event_id)).filter(application_event::Column::ApplicationId.eq(id)).exec(db).await?;
    Ok(())
}

/// The agent's bulk sync: every application by its `external_ref` with its events, in one transaction.
pub async fn sync(db: &DatabaseConnection, user_id: i64, items: Vec<SyncItem>, origin: Origin) -> ApiResult<Vec<Synced>> {
    if items.len() > MAX_SYNC {
        return Err(ApiError::BadRequest(format!("at most {MAX_SYNC} applications per sync")));
    }
    let tx = db.begin().await?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let external_ref = field(item.application.external_ref.clone());
        let id = upsert(&tx, user_id, item.application, !item.events.is_empty()).await?;
        let added = if item.events.is_empty() {
            first_step(&tx, id).await?;
            0
        } else {
            add_events(&tx, user_id, id, item.events, origin).await?
        };
        out.push(Synced { id, external_ref, added });
    }
    tx.commit().await?;
    Ok(out)
}
