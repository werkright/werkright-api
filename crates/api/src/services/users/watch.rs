//! Who reads so many jobs that it looks like copying them: what the website counts per hour and network, and what accounts
//! read through their agents. For the operator's dashboard and a mail once a day. In memory only, a restart forgets it.

use super::reading;
use crate::error::ApiResult;
use crate::services::sources::alerts::Mailer;
use crate::services::sources::flows;
use chrono::{DateTime, Duration, DurationRound, Utc};
use entity::user;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex, PoisonError};
use utoipa::ToSchema;

/// Reads of one network in 24 hours from which it is listed.
const NETWORK_READS: u64 = 1000;
/// An hour with so many times the reads of the others stands out, from a floor on.
const PEAK_TIMES: u64 = 10;
const PEAK_READS: u64 = 2000;
/// New accounts in 24 hours.
const SIGNUPS: u64 = 20;
/// Refused reads of a network worth a mail, one eager visitor is not.
const TELL_REFUSED: u64 = 100;
const LISTED: usize = 20;

/// What one instance of the website counted since it last told.
#[derive(Deserialize, ToSchema)]
pub struct ReadsInput {
    pub people: u64,
    /// By search engines whose address was checked.
    pub engines: u64,
    pub refused: u64,
    /// Those that read much today.
    pub networks: Vec<NetworkReads>,
}

#[derive(Deserialize, ToSchema)]
pub struct NetworkReads {
    /// `203.0.113.0/24` or an IPv6 /48, never a single address.
    pub network: String,
    pub reads: u64,
    pub refused: u64,
}

/// Job reads on the website within one hour.
#[derive(Clone, Default, Serialize, ToSchema)]
pub struct WatchHour {
    pub at: DateTime<Utc>,
    pub people: u64,
    pub engines: u64,
    pub refused: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SuspectKind {
    /// A network that opens many jobs on the website, `who` is the network.
    Network,
    /// An account whose agent reads many jobs, `who` is its number.
    AccountReads,
    /// An account that asks for many application forms.
    AccountForms,
    /// An hour with far more reads than the others.
    Peak,
    /// Many new accounts in a day.
    Signups,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct Suspect {
    pub kind: SuspectKind,
    pub who: String,
    pub count: u64,
    /// The limit it runs into, none when the number only stands out.
    pub limit: Option<u64>,
    /// Requests over a limit that were refused.
    pub refused: u64,
}

#[derive(Serialize, ToSchema)]
pub struct Watch {
    /// The last 24 hours, the oldest first, hours without a read left out.
    pub hours: Vec<WatchHour>,
    pub suspects: Vec<Suspect>,
}

type Networks = HashMap<String, BTreeMap<DateTime<Utc>, (u64, u64)>>;

#[derive(Default)]
struct Held {
    hours: BTreeMap<DateTime<Utc>, WatchHour>,
    networks: Networks,
    told: Option<DateTime<Utc>>,
}

static HELD: LazyLock<Mutex<Held>> = LazyLock::new(Mutex::default);

fn hour() -> DateTime<Utc> {
    Utc::now().duration_trunc(Duration::hours(1)).unwrap_or_default()
}

/// Adds what the website counted.
pub fn add(input: ReadsInput) {
    let now = hour();
    let since = now - Duration::hours(23);
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    held.hours.retain(|at, _| *at >= since);
    held.networks.retain(|_, hours| {
        hours.retain(|at, _| *at >= since);
        !hours.is_empty()
    });
    let current = held.hours.entry(now).or_insert_with(|| WatchHour { at: now, ..Default::default() });
    current.people += input.people;
    current.engines += input.engines;
    current.refused += input.refused;
    for n in input.networks {
        let (reads, refused) = held.networks.entry(n.network).or_default().entry(now).or_default();
        *reads += n.reads;
        *refused += n.refused;
    }
}

/// An hour far above the average of the others. The running one counts too, a flood is to be seen at once.
fn peak(hours: &[WatchHour]) -> Option<Suspect> {
    let top = hours.iter().max_by_key(|h| h.people)?;
    let others = hours.iter().filter(|h| h.at != top.at).map(|h| h.people).sum::<u64>() / (hours.len() as u64 - 1).max(1);
    (top.people >= PEAK_READS && top.people > PEAK_TIMES * others.max(1)).then(|| Suspect { kind: SuspectKind::Peak, who: top.at.to_rfc3339(), count: top.people, limit: None, refused: top.refused })
}

pub async fn watch(db: &DatabaseConnection) -> ApiResult<Watch> {
    let signups = user::Entity::find().filter(user::Column::CreatedAt.gt(Utc::now() - Duration::days(1))).count(db).await?;
    let (hours, mut suspects) = {
        let held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        let networks = held.networks.iter().filter_map(|(network, hours)| {
            let (count, refused) = hours.values().fold((0, 0), |(reads, refused), h| (reads + h.0, refused + h.1));
            (count >= NETWORK_READS || refused > 0).then(|| Suspect { kind: SuspectKind::Network, who: network.clone(), count, limit: None, refused })
        });
        (held.hours.values().cloned().collect::<Vec<_>>(), networks.collect::<Vec<_>>())
    };
    let account = |kind| move |b: Busy| Suspect { kind, who: b.user_id.to_string(), count: b.count, limit: Some(b.limit), refused: b.refused };
    suspects.extend(reading::busy().into_iter().map(account(SuspectKind::AccountReads)));
    suspects.extend(flows::busy().into_iter().map(account(SuspectKind::AccountForms)));
    suspects.extend(peak(&hours));
    if signups >= SIGNUPS {
        suspects.push(Suspect { kind: SuspectKind::Signups, who: String::new(), count: signups, limit: None, refused: 0 });
    }
    suspects.sort_by_key(|s| std::cmp::Reverse((s.refused, s.count)));
    suspects.truncate(LISTED);
    Ok(Watch { hours, suspects })
}

/// An account that used at least half of a daily limit.
pub struct Busy {
    pub user_id: i64,
    pub count: u64,
    pub limit: u64,
    pub refused: u64,
}

impl Busy {
    pub fn of(user_id: i64, count: u64, limit: u64, refused: u64) -> Option<Self> {
        (count * 2 >= limit).then_some(Self { user_id, count, limit, refused })
    }
}

/// Mails the operator what was refused or stands out, at most once a day.
pub async fn tell(db: &DatabaseConnection, mailer: &Mailer) -> ApiResult<()> {
    let found: Vec<Suspect> = watch(db).await?.suspects.into_iter().filter(|s| s.refused >= TELL_REFUSED || s.limit.is_some() && s.refused > 0 || matches!(s.kind, SuspectKind::Peak | SuspectKind::Signups)).collect();
    if found.is_empty() {
        return Ok(());
    }
    {
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        if held.told.is_some_and(|at| Utc::now() - at < Duration::days(1)) {
            return Ok(());
        }
        held.told = Some(Utc::now());
    }
    let lines: Vec<String> = found
        .iter()
        .map(|s| match s.kind {
            SuspectKind::Network => format!("Netz {}: {} Jobs geöffnet, {} abgelehnt", s.who, s.count, s.refused),
            SuspectKind::AccountReads => format!("Konto {}: {} Jobs über den Agent gelesen, {} abgelehnt", s.who, s.count, s.refused),
            SuspectKind::AccountForms => format!("Konto {}: {} Formulare abgefragt, {} abgelehnt", s.who, s.count, s.refused),
            SuspectKind::Peak => format!("{} Jobs in der Stunde ab {}, viel mehr als sonst", s.count, s.who),
            SuspectKind::Signups => format!("{} neue Konten in 24 Stunden", s.count),
        })
        .collect();
    let body = format!("{}\n\nWas über einem Limit lag, wurde schon abgelehnt. Mehr steht unter https://werkright.com/admin. Die nächste Mail dieser Art kommt frühestens in 24 Stunden.", lines.join("\n"));
    if let Err(e) = mailer.note("werkright: verdächtig viele Zugriffe", body).await {
        tracing::error!("mail about suspicious reads not sent: {e}");
    }
    Ok(())
}
