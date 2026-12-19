//! Versioned site specs: every push that changes content becomes a revision, runners get each site's active one.

use crate::error::{ApiError, ApiResult};
use chrono::Utc;
use entity::{site, site_spec};
use sea_orm::sea_query::{Expr, ExprTrait, IntoCondition, OnConflict};
use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, JoinType, QueryFilter, QueryOrder, QuerySelect, RelationTrait, TransactionTrait};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use werkright_core::spec::{ActiveSpec, PushResult, SpecBundle, SpecRevision};

fn hash(bundle: &SpecBundle) -> String {
    let mut h = Sha256::new();
    h.update(bundle.manifest.as_bytes());
    for (name, content) in &bundle.files {
        h.update([0]);
        h.update(name.as_bytes());
        h.update([0]);
        h.update(content.as_bytes());
    }
    hex::encode(h.finalize())
}

/// Stores a bundle as the next revision unless its content equals the latest one. An unpinned site moves to it.
pub async fn push(db: &DatabaseConnection, bundle: SpecBundle) -> ApiResult<PushResult> {
    if bundle.site.is_empty() || bundle.site.contains('/') {
        return Err(ApiError::BadRequest("site must be a folder name".into()));
    }
    let digest = hash(&bundle);
    let tx = db.begin().await?;
    site::Entity::insert(site::ActiveModel { id: Set(bundle.site.clone()), active_revision: Set(None), pinned: Set(false), updated_at: Set(Utc::now().into()) })
        .on_conflict(OnConflict::column(site::Column::Id).do_nothing().to_owned())
        .exec_without_returning(&tx)
        .await?;
    let current = site::Entity::find_by_id(&bundle.site).one(&tx).await?.ok_or(ApiError::NotFound)?;
    let latest = site_spec::Entity::find().filter(site_spec::Column::SiteId.eq(&bundle.site)).order_by_desc(site_spec::Column::Revision).one(&tx).await?;
    if let Some(l) = latest.as_ref().filter(|l| l.hash == digest) {
        tx.commit().await?;
        return Ok(PushResult { revision: l.revision, created: false, pinned: current.pinned });
    }
    let revision = latest.map_or(1, |l| l.revision + 1);
    site_spec::Entity::insert(site_spec::ActiveModel {
        site_id: Set(bundle.site.clone()),
        revision: Set(revision),
        hash: Set(digest),
        manifest: Set(bundle.manifest),
        files: Set(serde_json::to_value(&bundle.files).unwrap_or_default()),
        created_at: Set(Utc::now().into()),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    if !current.pinned {
        set_active(&tx, &bundle.site, revision, false).await?;
    }
    tx.commit().await?;
    Ok(PushResult { revision, created: true, pinned: current.pinned })
}

async fn set_active(tx: &impl sea_orm::ConnectionTrait, site_id: &str, revision: i32, pinned: bool) -> ApiResult<()> {
    site::Entity::update_many()
        .col_expr(site::Column::ActiveRevision, sea_orm::sea_query::Expr::value(revision))
        .col_expr(site::Column::Pinned, sea_orm::sea_query::Expr::value(pinned))
        .col_expr(site::Column::UpdatedAt, sea_orm::sea_query::Expr::value(Utc::now()))
        .filter(site::Column::Id.eq(site_id))
        .exec(tx)
        .await?;
    Ok(())
}

/// Pins a site to a stored revision (a rollback), or with `None` unpins it and moves it to its latest revision.
pub async fn pin(db: &DatabaseConnection, site_id: &str, revision: Option<i32>) -> ApiResult<ActiveSpec> {
    let target = match revision {
        Some(r) => site_spec::Entity::find().filter(site_spec::Column::SiteId.eq(site_id)).filter(site_spec::Column::Revision.eq(r)).one(db).await?,
        None => site_spec::Entity::find().filter(site_spec::Column::SiteId.eq(site_id)).order_by_desc(site_spec::Column::Revision).one(db).await?,
    }
    .ok_or(ApiError::NotFound)?;
    set_active(db, site_id, target.revision, revision.is_some()).await?;
    Ok(ActiveSpec { site: site_id.to_string(), revision: target.revision, hash: target.hash, pinned: revision.is_some() })
}

/// Every site's active revision.
pub async fn active(db: &DatabaseConnection) -> ApiResult<Vec<ActiveSpec>> {
    let active = site_spec::Relation::Site
        .def()
        .on_condition(|spec, site| Expr::col((site, site::Column::ActiveRevision)).equals((spec, site_spec::Column::Revision)).into_condition());
    let rows: Vec<(String, i32, String, bool)> = site_spec::Entity::find()
        .select_only()
        .columns([site_spec::Column::SiteId, site_spec::Column::Revision, site_spec::Column::Hash])
        .column(site::Column::Pinned)
        .join(JoinType::InnerJoin, active)
        .into_tuple()
        .all(db)
        .await?;
    Ok(rows.into_iter().map(|(site, revision, hash, pinned)| ActiveSpec { site, revision, hash, pinned }).collect())
}

/// One stored revision with its content.
pub async fn get(db: &DatabaseConnection, site_id: &str, revision: i32) -> ApiResult<SpecRevision> {
    let m = site_spec::Entity::find()
        .filter(site_spec::Column::SiteId.eq(site_id))
        .filter(site_spec::Column::Revision.eq(revision))
        .one(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    let files: BTreeMap<String, String> = serde_json::from_value(m.files).unwrap_or_default();
    Ok(SpecRevision { site: m.site_id, revision: m.revision, hash: m.hash, manifest: m.manifest, files })
}
