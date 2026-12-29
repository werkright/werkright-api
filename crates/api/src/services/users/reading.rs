//! What an account's agents read of the jobs a day. Every ad is a random read on production's disk, and the job data
//! must not leave as a bulk export.

use crate::error::{ApiError, ApiResult};
use crate::services::users::plan::{self, Use};
use crate::services::users::watch::Busy;
use chrono::{DateTime, Utc};
use entity::user;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

const DAY: Duration = Duration::from_secs(24 * 3600);
const READS_PER_DAY: u32 = 1000;
/// On an account's first day, so a row of new ones does not carry the data away.
const FIRST_DAY_READS: u32 = 300;

struct Reads {
    since: Instant,
    count: u32,
    most: u32,
    refused: u32,
}

/// Each account's reads since its day began. In memory, the API is one process.
static READS: LazyLock<Mutex<HashMap<i64, Reads>>> = LazyLock::new(Mutex::default);

fn most(user: &user::Model) -> u32 {
    if Utc::now() < first_day_ends(user) { FIRST_DAY_READS } else { READS_PER_DAY }
}

fn first_day_ends(user: &user::Model) -> DateTime<Utc> {
    user.created_at.to_utc() + chrono::Duration::days(1)
}

/// When an account over its limit reads on: its day ends, or its first day does and the higher limit begins.
fn again_at(user: &user::Model, since: Instant) -> DateTime<Utc> {
    let ends = plan::day_after(since);
    if most(user) == FIRST_DAY_READS { ends.min(first_day_ends(user)) } else { ends }
}

/// What the account's agents read in the running day.
pub fn usage(user: &user::Model) -> Use {
    let all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    let reads = all.get(&user.id).filter(|r| r.since.elapsed() < DAY);
    Use::of(reads.map_or(0, |r| r.count.into()), Some(most(user).into()), reads.map(|r| again_at(user, r.since)))
}

/// Counts so many reads, or refuses them over the daily limit.
pub fn admit(user: &user::Model, reads_now: u32) -> ApiResult<()> {
    let most = most(user);
    let mut all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, r| r.since.elapsed() < DAY);
    let reads = all.entry(user.id).or_insert_with(|| Reads { since: Instant::now(), count: 0, most, refused: 0 });
    reads.most = most;
    if reads.count >= most {
        reads.refused += 1;
        let first = if most == FIRST_DAY_READS { "on an account's first day" } else { "a day" };
        return Err(ApiError::UsedUp(format!(
            "the limit of {most} job reads through agents {first} is used up. An opened ad counts one, a search one for every 20 jobs it goes through. {}",
            plan::goes_on(again_at(user, reads.since))
        )));
    }
    reads.count += reads_now;
    Ok(())
}

/// The accounts that read much today.
pub fn busy() -> Vec<Busy> {
    let all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    let today = all.iter().filter(|(_, r)| r.since.elapsed() < DAY);
    today.filter_map(|(id, r)| Busy::of(*id, r.count.into(), r.most.into(), r.refused.into())).collect()
}
