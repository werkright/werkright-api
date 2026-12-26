//! The order of the job list without words. Sorted by when a job was first seen alone, one source's crawl filled pages
//! (895 LinkedIn jobs in a row on 2026-12-26), so among the newest jobs a source gets `PER_SOURCE` of any `RUN` places in a
//! row, never two in a row, and the next newest of the others move up.

use chrono::{DateTime, FixedOffset};
use entity::job;
use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use std::collections::{HashMap, VecDeque};

/// The newest jobs held in memory. Further down the list is in the plain order.
const HELD: u64 = 20_000;
/// A page of the list.
const RUN: usize = 20;
const PER_SOURCE: usize = 4;

/// The newest open lead jobs, newest first.
#[derive(Default)]
pub struct Newest {
    /// The job and a number for its source.
    pub jobs: Vec<(i64, u16)>,
    /// The last one held, none when there are no more.
    pub end: Option<(DateTime<FixedOffset>, i64)>,
}

pub async fn newest(db: &impl ConnectionTrait) -> Result<Newest, DbErr> {
    let rows: Vec<(i64, String, DateTime<FixedOffset>)> = job::Entity::find()
        .select_only()
        .columns([job::Column::Id, job::Column::SourceId, job::Column::FirstSeen])
        .filter(job::Column::ClosedAt.is_null())
        .filter(job::Column::DupOf.is_null())
        .order_by_desc(job::Column::FirstSeen)
        .order_by_desc(job::Column::Id)
        .limit(HELD)
        .into_tuple()
        .all(db)
        .await?;
    let end = rows.last().filter(|_| rows.len() as u64 == HELD).map(|(id, _, seen)| (*seen, *id));
    let mut numbers: HashMap<String, u16> = HashMap::new();
    let jobs = rows
        .into_iter()
        .map(|(id, source, _)| {
            let next = numbers.len() as u16;
            (id, *numbers.entry(source).or_insert(next))
        })
        .collect();
    Ok(Newest { jobs, end })
}

/// The first `n` of these jobs (newest first) in the list's order. Where too few sources are left it is the plain one.
pub fn spread(jobs: &[(i64, u16)], n: usize) -> Vec<i64> {
    let mut waiting: Vec<VecDeque<usize>> = Vec::new();
    for (at, (_, source)) in jobs.iter().enumerate() {
        let source = usize::from(*source);
        if waiting.len() <= source {
            waiting.resize_with(source + 1, VecDeque::new);
        }
        waiting[source].push_back(at);
    }
    let mut lately = vec![0usize; waiting.len()];
    let mut placed: Vec<usize> = Vec::with_capacity(n.min(jobs.len()));
    while placed.len() < n.min(jobs.len()) {
        if let Some(gone) = placed.len().checked_sub(RUN).map(|i| placed[i]) {
            lately[usize::from(jobs[gone].1)] -= 1;
        }
        let last = placed.last().map(|at| usize::from(jobs[*at].1));
        // The newest whose source has room and was not the last one, else with room, else the newest of all.
        let next = waiting.iter().enumerate().filter_map(|(source, of)| Some((lately[source] >= PER_SOURCE, last == Some(source), *of.front()?, source))).min();
        let Some((_, _, at, source)) = next else { break };
        waiting[source].pop_front();
        lately[source] += 1;
        placed.push(at);
    }
    placed.into_iter().map(|at| jobs[at].0).collect()
}
