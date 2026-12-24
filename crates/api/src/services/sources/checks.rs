//! Open jobs for the daily check that a site's `questions` flow still reads its application form.

use crate::error::{ApiError, ApiResult};
use crate::services::sources::flows::form_url;
use chrono::Utc;
use entity::{job, site, site_spec, source_scope};
use sea_orm::{ColumnTrait, DatabaseConnection, DbBackend, EntityTrait, QueryFilter, QuerySelect, Statement};
use serde_yaml_ng::Value;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use werkright_core::run::FormJob;

/// More than one check reads, some turn out closed.
const JOBS: usize = 8;
const SCOPES: usize = 40;
/// Rows read from `job`, spread over the picked scopes.
const ROWS: usize = 200;

/// The first open jobs of each scope in index order, so the cost is bounded by `ROWS` whatever the source's size.
const PICK: &str = "SELECT j.* FROM unnest($2::text[]) AS s(scope) CROSS JOIN LATERAL \
    (SELECT * FROM job WHERE source_id = $1 AND scope = s.scope AND closed_at IS NULL LIMIT $3) j";

/// A place in an order that is another one every hour.
fn turn(key: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    (Utc::now().timestamp() / 3600, key).hash(&mut h);
    h.finish()
}

/// A few open jobs of the site with the address of their form, one per company first.
pub async fn jobs(db: &DatabaseConnection, site_id: &str) -> ApiResult<Vec<FormJob>> {
    let revision = site::Entity::find_by_id(site_id).one(db).await?.and_then(|s| s.active_revision).ok_or(ApiError::NotFound)?;
    let text: String = site_spec::Entity::find()
        .select_only()
        .column(site_spec::Column::Manifest)
        .filter(site_spec::Column::SiteId.eq(site_id))
        .filter(site_spec::Column::Revision.eq(revision))
        .into_tuple()
        .one(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    let manifest: Value = serde_yaml_ng::from_str(&text).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let source = manifest["site"]["source_id"].as_str().unwrap_or(site_id);
    let mut scopes: Vec<String> = source_scope::Entity::find()
        .select_only()
        .column(source_scope::Column::Scope)
        .filter(source_scope::Column::SourceId.eq(source))
        .filter(source_scope::Column::OpenCount.gt(0))
        .into_tuple()
        .all(db)
        .await?;
    // A source shared by many platforms names its scopes by host, only those of this site have its form.
    if source != site_id {
        let named = manifest["site"]["hosts"].as_sequence().into_iter().flatten().chain([&manifest["site"]["domain"]]);
        let hosts: Vec<&str> = named.filter_map(Value::as_str).collect();
        scopes.retain(|s| hosts.iter().any(|h| s == h || s.strip_suffix(h).is_some_and(|rest| rest.ends_with('.'))));
    }
    if scopes.is_empty() {
        return Ok(Vec::new());
    }
    scopes.sort_by_cached_key(|s| turn(s));
    scopes.truncate(SCOPES);
    let each = (ROWS / scopes.len()) as i64;
    let mut open = job::Entity::find().from_raw_sql(Statement::from_sql_and_values(DbBackend::Postgres, PICK, [source.into(), scopes.into(), each.into()])).all(db).await?;
    open.sort_by_cached_key(|j| turn(j.id));
    let mut companies = HashSet::new();
    let (mut first, more): (Vec<_>, Vec<_>) = open.into_iter().partition(|j| companies.insert(j.company.as_ref().unwrap_or(&j.scope).to_lowercase()));
    first.extend(more);
    Ok(first.into_iter().filter_map(|j| Some(FormJob { id: j.id, url: form_url(&manifest, &j)?, company: j.company })).take(JOBS).collect())
}
