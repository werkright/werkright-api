//! What an account's agents read of the jobs a day. Every ad is a random read on production's disk, and the job data
//! must not leave as a bulk export.

use crate::error::{ApiError, ApiResult};
use crate::services::users::watch::Busy;
use chrono::Utc;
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

/// Counts so many reads, or refuses them over the daily limit.
pub fn admit(user: &user::Model, reads_now: u32) -> ApiResult<()> {
    let most = if Utc::now() - user.created_at.to_utc() < chrono::Duration::days(1) { FIRST_DAY_READS } else { READS_PER_DAY };
    let mut all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, r| r.since.elapsed() < DAY);
    let reads = all.entry(user.id).or_insert_with(|| Reads { since: Instant::now(), count: 0, most, refused: 0 });
    reads.most = most;
    if reads.count >= most {
        reads.refused += 1;
        return Err(ApiError::TooManyRequests);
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
