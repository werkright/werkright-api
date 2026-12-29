//! What an account's agents read of the jobs a day. Every ad is a random read on production's disk, and the job data
//! must not leave as a bulk export.

use crate::error::{ApiError, ApiResult};
use crate::services::users::plan::{self, Use};
use crate::services::users::watch::Busy;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

const DAY: Duration = Duration::from_secs(24 * 3600);
const READS_PER_DAY: u32 = 1000;

struct Reads {
    since: Instant,
    count: u32,
    refused: u32,
}

/// Each account's reads since its day began. In memory, the API is one process.
static READS: LazyLock<Mutex<HashMap<i64, Reads>>> = LazyLock::new(Mutex::default);

/// What the account's agents read in the running day.
pub fn usage(user_id: i64) -> Use {
    let all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    let reads = all.get(&user_id).filter(|r| r.since.elapsed() < DAY);
    Use::of(reads.map_or(0, |r| r.count.into()), Some(READS_PER_DAY.into()), reads.map(|r| plan::day_after(r.since)))
}

/// Counts so many reads, or refuses them over the daily limit.
pub fn admit(user_id: i64, reads_now: u32) -> ApiResult<()> {
    let mut all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, r| r.since.elapsed() < DAY);
    let reads = all.entry(user_id).or_insert_with(|| Reads { since: Instant::now(), count: 0, refused: 0 });
    if reads.count >= READS_PER_DAY {
        reads.refused += 1;
        return Err(ApiError::UsedUp(format!(
            "the limit of {READS_PER_DAY} job reads through agents a day is used up. An opened ad counts one, a search one for every 20 jobs it goes through. {}",
            plan::goes_on(plan::day_after(reads.since))
        )));
    }
    reads.count += reads_now;
    Ok(())
}

/// The accounts that read much today.
pub fn busy() -> Vec<Busy> {
    let all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    let today = all.iter().filter(|(_, r)| r.since.elapsed() < DAY);
    today.filter_map(|(id, r)| Busy::of(*id, r.count.into(), READS_PER_DAY.into(), r.refused.into())).collect()
}
