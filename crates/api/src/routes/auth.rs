//! The OAuth redirects and the session cookie.

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::services::users::auth::{self, OAuthConfig, Provider, SESSION_DAYS};
use crate::services::users;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::response::Redirect;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use cookie::time::Duration;
use entity::user;
use serde::Deserialize;

const SESSION_COOKIE: &str = "session";
const STATE_COOKIE: &str = "oauth_state";

fn cookie(config: &OAuthConfig, name: &'static str, value: String, path: &'static str, max_age: Duration) -> Cookie<'static> {
    Cookie::build((name, value)).path(path).max_age(max_age).http_only(true).same_site(SameSite::Lax).secure(config.secure()).build()
}

/// Only a local path, never another origin, so the login cannot be turned into an open redirect.
fn safe_return(to: Option<&str>) -> String {
    match to {
        Some(p) if p.starts_with('/') && !p.starts_with("//") && !p.contains('\\') => p.to_string(),
        _ => "/".into(),
    }
}

#[derive(Deserialize)]
pub struct LoginQuery {
    return_to: Option<String>,
}

/// Starts the provider's consent flow and remembers state, PKCE verifier and the page to return to.
pub async fn login(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Query(q): Query<LoginQuery>,
    jar: CookieJar,
) -> ApiResult<(CookieJar, Redirect)> {
    let p = Provider::parse(&provider).ok_or(ApiError::NotFound)?;
    let auth = state.oauth.authorize(p).ok_or(ApiError::NotFound)?;
    let value = format!("{}.{}.{}.{}", p.name(), auth.state, auth.verifier, safe_return(q.return_to.as_deref()));
    Ok((jar.add(cookie(&state.oauth, STATE_COOKIE, value, "/auth", Duration::minutes(10))), Redirect::to(&auth.url)))
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

/// Finishes the flow: checks the state, exchanges the code, links or creates the user, opens a session.
pub async fn callback(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Query(q): Query<CallbackQuery>,
    jar: CookieJar,
) -> ApiResult<(CookieJar, Redirect)> {
    let p = Provider::parse(&provider).ok_or(ApiError::NotFound)?;
    let stored = jar.get(STATE_COOKIE).ok_or(ApiError::Unauthorized)?.value().to_owned();
    let mut parts = stored.splitn(4, '.');
    let (Some(name), Some(nonce), Some(verifier), Some(back)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(ApiError::Unauthorized);
    };
    if name != p.name() || q.state.as_deref() != Some(nonce) {
        return Err(ApiError::Unauthorized);
    }
    let back = safe_return(Some(back));
    let jar = jar.remove(Cookie::build(STATE_COOKIE).path("/auth"));
    // The user pressed cancel at the provider: back to where they came from, nothing stored.
    let Some(code) = q.code else { return Ok((jar, Redirect::to(&back))) };

    let profile = auth::fetch_profile(&state.http, &state.oauth, p, code, verifier.to_owned()).await?;
    let user_id = users::link(&state.db, p, profile).await?;
    let token = auth::open_session(&state.db, user_id).await?;
    Ok((jar.add(cookie(&state.oauth, SESSION_COOKIE, token, "/", Duration::days(SESSION_DAYS))), Redirect::to(&back)))
}

/// Ends the session on the server and in the browser.
pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> ApiResult<(CookieJar, Redirect)> {
    if let Some(c) = jar.get(SESSION_COOKIE) {
        auth::close_session(&state.db, c.value()).await?;
    }
    Ok((jar.remove(Cookie::build(SESSION_COOKIE).path("/")), Redirect::to("/")))
}

/// The signed in user, from the session cookie. Rejects with 401 when there is none.
pub struct CurrentUser(pub user::Model);

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get(SESSION_COOKIE).ok_or(ApiError::Unauthorized)?;
        auth::session_user(&state.db, token.value()).await?.map(Self).ok_or(ApiError::Unauthorized)
    }
}
