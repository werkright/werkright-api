//! What an account's agents read of the jobs a day. Every ad is a random read on production's disk, and the job data
//! must not leave as a bulk export.

use crate::error::{ApiError, ApiResult};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

const DAY: Duration = Duration::from_secs(24 * 3600);
const READS_PER_DAY: u32 = 1000;

/// Each account's reads since its day began. In memory, the API is one process.
static READS: LazyLock<Mutex<HashMap<i64, (Instant, u32)>>> = LazyLock::new(Mutex::default);

/// Counts so many reads, or refuses them over the daily limit.
pub fn admit(user_id: i64, reads_now: u32) -> ApiResult<()> {
    let mut all = READS.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|_, (since, _)| since.elapsed() < DAY);
    let reads = &mut all.entry(user_id).or_insert_with(|| (Instant::now(), 0)).1;
    if *reads >= READS_PER_DAY {
        return Err(ApiError::TooManyRequests);
    }
    *reads += reads_now;
    Ok(())
}
