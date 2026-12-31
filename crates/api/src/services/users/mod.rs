pub mod agent;
pub mod applications;
pub mod auth;
pub mod collections;
pub mod plan;
pub mod reading;
pub mod watch;
pub mod search_mail;

use crate::error::{ApiError, ApiResult};
use crate::services::users::auth::{Profile, Provider};
use entity::{user, user_account};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct Me {
    pub id: i64,
    pub name: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
    /// Linked sign in providers, for example google or github.
    pub providers: Vec<String>,
    /// Sees `/admin`.
    pub admin: bool,
}

pub async fn me(db: &DatabaseConnection, user: user::Model) -> ApiResult<Me> {
    let accounts = user_account::Entity::find().filter(user_account::Column::UserId.eq(user.id)).all(db).await?;
    let providers = accounts.into_iter().map(|a| a.provider).collect();
    Ok(Me { id: user.id, name: user.name, email: user.email, avatar_url: user.avatar_url, providers, admin: user.admin })
}

/// Deletes the account with everything in it. Not while a plan renews itself, its payments would go on without an account.
pub async fn delete(db: &DatabaseConnection, user_id: i64) -> ApiResult<()> {
    if plan::renews(db, user_id).await? {
        return Err(ApiError::PaymentRequired);
    }
    user::Entity::delete_by_id(user_id).exec(db).await?;
    Ok(())
}

/// Same provider identity means the same user. Otherwise a verified email links to the user who
/// already has it, and only then a new user is created.
pub async fn link(db: &DatabaseConnection, p: Provider, profile: Profile) -> ApiResult<i64> {
    let existing = user_account::Entity::find_by_id((p.name().to_string(), profile.subject.clone())).one(db).await?;
    if let Some(account) = existing {
        return Ok(account.user_id);
    }
    let by_email = match &profile.email {
        Some(email) => user::Entity::find().filter(user::Column::Email.eq(email.clone())).one(db).await?,
        None => None,
    };
    let user_id = match by_email {
        Some(u) => u.id,
        None => {
            user::ActiveModel {
                email: Set(profile.email.clone()),
                name: Set(profile.name.clone()),
                avatar_url: Set(profile.avatar.clone()),
                ..Default::default()
            }
            .insert(db)
            .await?
            .id
        }
    };
    user_account::ActiveModel {
        provider: Set(p.name().to_string()),
        subject: Set(profile.subject),
        user_id: Set(user_id),
        email: Set(profile.email),
        ..Default::default()
    }
    .insert(db)
    .await?;
    Ok(user_id)
}
