//! Sign in of the user's local agent: OAuth 2.1 authorization code with PKCE (S256) and a loopback redirect
//! (RFC 8252). The website asks the signed in user to approve the agent and hands it a one time code, the agent trades
//! code and verifier for a token it sends as `Authorization: Bearer`. Only hashes of codes and tokens are stored.
//!
//! The phone app signs in the same way at its own address and gets a session instead, it acts as the user and no agent.

use crate::error::{ApiError, ApiResult};
use crate::services::users::auth;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use entity::{agent_grant, agent_token, user};
use oauth2::{CsrfToken, PkceCodeChallenge, PkceCodeVerifier};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

/// A code is traded within this time.
const GRANT_MINUTES: i64 = 5;
/// `last_used_at` is written at most this often.
const TOUCH_MINUTES: i64 = 60;

fn hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret))
}

/// Where the phone app takes its code. Another app could claim the address too, the code is worth nothing without the verifier.
const APP_REDIRECT: &str = "com.werkright.app://signed-in";

/// Only a loopback address on the user's machine may receive the code.
fn loopback(uri: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(uri) else { return false };
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost")) && url.port().is_some()
}

#[derive(Deserialize, ToSchema)]
pub struct GrantInput {
    /// BASE64URL(SHA256(verifier)) without padding.
    pub code_challenge: String,
    pub redirect_uri: String,
    /// The machine or client name the user sees in the list of connected agents.
    pub name: String,
}

#[derive(Serialize, ToSchema)]
pub struct Grant {
    pub code: String,
}

#[derive(Deserialize, ToSchema)]
pub struct TokenInput {
    pub code: String,
    pub code_verifier: String,
    pub redirect_uri: String,
}

#[derive(Serialize, ToSchema)]
pub struct TokenOutput {
    pub access_token: String,
    pub token_type: String,
}

#[derive(Serialize, ToSchema)]
pub struct AgentToken {
    pub id: i64,
    pub name: String,
    pub created_at: DateTime<FixedOffset>,
    pub last_used_at: Option<DateTime<FixedOffset>>,
}

/// The signed in user approved an agent: a code for its loopback address.
pub async fn grant(db: &DatabaseConnection, user_id: i64, input: GrantInput) -> ApiResult<Grant> {
    if input.redirect_uri != APP_REDIRECT && !loopback(&input.redirect_uri) {
        return Err(ApiError::BadRequest("redirect_uri must be a loopback address with a port or the app's own".into()));
    }
    if input.code_challenge.len() != 43 {
        return Err(ApiError::BadRequest("code_challenge must be S256".into()));
    }
    if input.name.trim().is_empty() {
        return Err(ApiError::BadRequest("name must not be empty".into()));
    }
    let code = CsrfToken::new_random_len(32).into_secret();
    agent_grant::ActiveModel {
        code_hash: Set(hash(&code)),
        user_id: Set(user_id),
        code_challenge: Set(input.code_challenge),
        redirect_uri: Set(input.redirect_uri),
        name: Set(input.name.trim().chars().take(100).collect()),
        expires_at: Set((Utc::now() + Duration::minutes(GRANT_MINUTES)).fixed_offset()),
    }
    .insert(db)
    .await?;
    agent_grant::Entity::delete_many().filter(agent_grant::Column::ExpiresAt.lt(Utc::now())).exec(db).await?;
    Ok(Grant { code })
}

/// Trades a code for a token, once.
pub async fn token(db: &DatabaseConnection, input: TokenInput) -> ApiResult<TokenOutput> {
    let found = agent_grant::Entity::find_by_id(hash(&input.code)).one(db).await?;
    let Some(g) = found else { return Err(ApiError::Unauthorized) };
    agent_grant::Entity::delete_by_id(g.code_hash.clone()).exec(db).await?;
    // RFC 7636 verifiers are 43 to 128 unreserved characters, oauth2 panics on others.
    let v = &input.code_verifier;
    if !(43..=128).contains(&v.len()) || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)) {
        return Err(ApiError::Unauthorized);
    }
    let challenge = PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(input.code_verifier));
    if g.expires_at < Utc::now() || g.redirect_uri != input.redirect_uri || challenge.as_str() != g.code_challenge {
        return Err(ApiError::Unauthorized);
    }
    if g.redirect_uri == APP_REDIRECT {
        return Ok(TokenOutput { access_token: auth::open_session(db, g.user_id).await?, token_type: "Bearer".into() });
    }
    let access_token = format!("wra_{}", CsrfToken::new_random_len(32).into_secret());
    agent_token::ActiveModel { user_id: Set(g.user_id), name: Set(g.name), token_hash: Set(hash(&access_token)), ..Default::default() }.insert(db).await?;
    Ok(TokenOutput { access_token, token_type: "Bearer".into() })
}

/// The user behind an agent token, none when it is unknown or revoked.
pub async fn token_user(db: &DatabaseConnection, token: &str, version: Option<&str>) -> ApiResult<Option<user::Model>> {
    let found = agent_token::Entity::find().filter(agent_token::Column::TokenHash.eq(hash(token))).find_also_related(user::Entity).one(db).await?;
    let Some((t, Some(u))) = found else { return Ok(None) };
    let updated = version.is_some() && version != t.version.as_deref();
    if updated || t.last_used_at.is_none_or(|at| at < Utc::now() - Duration::minutes(TOUCH_MINUTES)) {
        let version = version.map(str::to_string).or(t.version);
        agent_token::ActiveModel { id: Set(t.id), last_used_at: Set(Some(Utc::now().fixed_offset())), version: Set(version), ..Default::default() }.update(db).await?;
    }
    Ok(Some(u))
}

pub async fn list(db: &DatabaseConnection, user_id: i64) -> ApiResult<Vec<AgentToken>> {
    let rows = agent_token::Entity::find().filter(agent_token::Column::UserId.eq(user_id)).order_by_desc(agent_token::Column::CreatedAt).all(db).await?;
    Ok(rows.into_iter().map(|t| AgentToken { id: t.id, name: t.name, created_at: t.created_at, last_used_at: t.last_used_at }).collect())
}

pub async fn revoke(db: &DatabaseConnection, user_id: i64, id: i64) -> ApiResult<()> {
    agent_token::Entity::delete_many().filter(agent_token::Column::Id.eq(id)).filter(agent_token::Column::UserId.eq(user_id)).exec(db).await?;
    Ok(())
}
