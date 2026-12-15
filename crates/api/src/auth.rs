//! Social login (Google, GitHub, Discord) and cookie sessions. The code is exchanged server to
//! server, so the provider's user endpoint is trusted without validating an ID token.

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{Duration, Utc};
use entity::{session, user, user_account};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const SESSION_COOKIE: &str = "session";
const STATE_COOKIE: &str = "oauth_state";
const SESSION_DAYS: i64 = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Google,
    Github,
    Discord,
}

impl Provider {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "google" => Some(Self::Google),
            "github" => Some(Self::Github),
            "discord" => Some(Self::Discord),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Github => "github",
            Self::Discord => "discord",
        }
    }

    fn authorize_url(self) -> &'static str {
        match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Github => "https://github.com/login/oauth/authorize",
            Self::Discord => "https://discord.com/oauth2/authorize",
        }
    }

    fn token_url(self) -> &'static str {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token",
            Self::Github => "https://github.com/login/oauth/access_token",
            Self::Discord => "https://discord.com/api/oauth2/token",
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Self::Google => "openid email profile",
            Self::Github => "read:user user:email",
            Self::Discord => "identify email",
        }
    }
}

/// Client credentials per provider, read from `OAUTH_<PROVIDER>_CLIENT_ID` and `_SECRET`.
#[derive(Clone, Default)]
pub struct OAuthConfig {
    /// Origin the browser sees, the callback URL is built from it.
    pub public_url: String,
    clients: Vec<(Provider, String, String)>,
}

impl OAuthConfig {
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let clients = [Provider::Google, Provider::Github, Provider::Discord]
            .into_iter()
            .filter_map(|p| {
                let key = p.name().to_uppercase();
                Some((p, var(&format!("OAUTH_{key}_CLIENT_ID"))?, var(&format!("OAUTH_{key}_CLIENT_SECRET"))?))
            })
            .collect();
        Self { public_url: var("PUBLIC_URL").unwrap_or_else(|| "http://localhost:3000".into()), clients }
    }

    fn client(&self, p: Provider) -> Option<(&str, &str)> {
        self.clients.iter().find(|(q, _, _)| *q == p).map(|(_, id, secret)| (id.as_str(), secret.as_str()))
    }

    fn callback(&self, p: Provider) -> String {
        format!("{}/auth/{}/callback", self.public_url, p.name())
    }

    fn secure(&self) -> bool {
        self.public_url.starts_with("https://")
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("os randomness");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

fn set_cookie(config: &OAuthConfig, name: &str, value: &str, path: &str, max_age: i64) -> String {
    let secure = if config.secure() { "; Secure" } else { "" };
    format!("{name}={value}; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}")
}

/// Only a local path, never another origin, so the login cannot be turned into an open redirect.
fn safe_return(to: Option<&str>) -> String {
    match to {
        Some(p) if p.starts_with('/') && !p.starts_with("//") && !p.contains('\\') => p.to_string(),
        _ => "/".into(),
    }
}

fn redirect(to: &str, cookies: &[String]) -> Response {
    let mut response = (StatusCode::FOUND, [(LOCATION, to.to_string())]).into_response();
    for c in cookies {
        if let Ok(value) = c.parse() {
            response.headers_mut().append(SET_COOKIE, value);
        }
    }
    response
}

#[derive(Deserialize)]
pub struct LoginQuery {
    return_to: Option<String>,
}

/// Starts the provider's consent flow and remembers the state and the page to return to.
pub async fn login(State(state): State<AppState>, Path(provider): Path<String>, Query(q): Query<LoginQuery>) -> ApiResult<Response> {
    let p = Provider::parse(&provider).ok_or(ApiError::NotFound)?;
    let (client_id, _) = state.oauth.client(p).ok_or(ApiError::NotFound)?;
    let nonce = random_hex(16);
    let back = safe_return(q.return_to.as_deref());
    let url = reqwest::Url::parse_with_params(
        p.authorize_url(),
        [
            ("client_id", client_id),
            ("redirect_uri", state.oauth.callback(p).as_str()),
            ("response_type", "code"),
            ("scope", p.scope()),
            ("state", nonce.as_str()),
            ("prompt", if p == Provider::Google { "select_account" } else { "consent" }),
        ],
    )
    .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let value = format!("{}.{}.{}", p.name(), nonce, hex_encode(&back));
    Ok(redirect(url.as_str(), &[set_cookie(&state.oauth, STATE_COOKIE, &value, "/auth", 600)]))
}

fn hex_encode(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<String> {
    let bytes = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

/// What the providers tell us about the person, normalized.
struct Profile {
    subject: String,
    email: Option<String>,
    name: Option<String>,
    avatar: Option<String>,
}

/// Finishes the flow: checks the state, exchanges the code, links or creates the user, opens a session.
pub async fn callback(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Query(q): Query<CallbackQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let p = Provider::parse(&provider).ok_or(ApiError::NotFound)?;
    let stored = cookie(&headers, STATE_COOKIE).ok_or(ApiError::Unauthorized)?;
    let mut parts = stored.splitn(3, '.');
    let (Some(name), Some(nonce), Some(back)) = (parts.next(), parts.next(), parts.next()) else { return Err(ApiError::Unauthorized) };
    if name != p.name() || q.state.as_deref() != Some(nonce) {
        return Err(ApiError::Unauthorized);
    }
    let back = safe_return(hex_decode(back).as_deref());
    let clear_state = set_cookie(&state.oauth, STATE_COOKIE, "", "/auth", 0);
    // The user pressed cancel at the provider: back to where they came from, nothing stored.
    let Some(code) = q.code else { return Ok(redirect(&back, &[clear_state])) };

    let profile = fetch_profile(&state, p, &code).await?;
    let user_id = link_user(&state, p, profile).await?;
    let token = random_hex(32);
    session::ActiveModel {
        id: Set(hash(&token)),
        user_id: Set(user_id),
        expires_at: Set((Utc::now() + Duration::days(SESSION_DAYS)).fixed_offset()),
        ..Default::default()
    }
    .insert(&state.db)
    .await?;
    let session_cookie = set_cookie(&state.oauth, SESSION_COOKIE, &token, "/", SESSION_DAYS * 86_400);
    Ok(redirect(&back, &[clear_state, session_cookie]))
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

async fn fetch_profile(state: &AppState, p: Provider, code: &str) -> ApiResult<Profile> {
    let (client_id, secret) = state.oauth.client(p).ok_or(ApiError::NotFound)?;
    let http = &state.http;
    let token: TokenResponse = http
        .post(p.token_url())
        .header("accept", "application/json")
        .form(&[
            ("client_id", client_id),
            ("client_secret", secret),
            ("code", code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", state.oauth.callback(p).as_str()),
        ])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(upstream)?
        .json()
        .await
        .map_err(upstream)?;
    let get = |url: &str| http.get(url).bearer_auth(&token.access_token).header("accept", "application/json");

    match p {
        Provider::Google => {
            #[derive(Deserialize)]
            struct G {
                sub: String,
                email: Option<String>,
                email_verified: Option<bool>,
                name: Option<String>,
                picture: Option<String>,
            }
            let g: G = get("https://openidconnect.googleapis.com/v1/userinfo").send().await.map_err(upstream)?.json().await.map_err(upstream)?;
            Ok(Profile { subject: g.sub, email: g.email.filter(|_| g.email_verified == Some(true)), name: g.name, avatar: g.picture })
        }
        Provider::Github => {
            #[derive(Deserialize)]
            struct U {
                id: i64,
                login: String,
                name: Option<String>,
                avatar_url: Option<String>,
            }
            #[derive(Deserialize)]
            struct E {
                email: String,
                primary: bool,
                verified: bool,
            }
            let u: U = get("https://api.github.com/user").send().await.map_err(upstream)?.json().await.map_err(upstream)?;
            let emails: Vec<E> = get("https://api.github.com/user/emails").send().await.map_err(upstream)?.json().await.unwrap_or_default();
            let email = emails.into_iter().find(|e| e.primary && e.verified).map(|e| e.email);
            Ok(Profile { subject: u.id.to_string(), email, name: u.name.or(Some(u.login)), avatar: u.avatar_url })
        }
        Provider::Discord => {
            #[derive(Deserialize)]
            struct D {
                id: String,
                username: String,
                global_name: Option<String>,
                avatar: Option<String>,
                email: Option<String>,
                verified: Option<bool>,
            }
            let d: D = get("https://discord.com/api/users/@me").send().await.map_err(upstream)?.json().await.map_err(upstream)?;
            let avatar = d.avatar.as_ref().map(|a| format!("https://cdn.discordapp.com/avatars/{}/{a}.png", d.id));
            Ok(Profile {
                email: d.email.filter(|_| d.verified == Some(true)),
                name: d.global_name.or(Some(d.username)),
                avatar,
                subject: d.id,
            })
        }
    }
}

fn upstream(e: reqwest::Error) -> ApiError {
    tracing::warn!("oauth provider: {e}");
    ApiError::Unauthorized
}

/// Same provider identity means the same user. Otherwise a verified email links to the user who
/// already has it, and only then a new user is created.
async fn link_user(state: &AppState, p: Provider, profile: Profile) -> ApiResult<i64> {
    let existing = user_account::Entity::find_by_id((p.name().to_string(), profile.subject.clone())).one(&state.db).await?;
    if let Some(account) = existing {
        return Ok(account.user_id);
    }
    let by_email = match &profile.email {
        Some(email) => user::Entity::find().filter(user::Column::Email.eq(email.clone())).one(&state.db).await?,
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
            .insert(&state.db)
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
    .insert(&state.db)
    .await?;
    Ok(user_id)
}

/// Ends the session on the server and in the browser.
pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(token) = cookie(&headers, SESSION_COOKIE) {
        session::Entity::delete_by_id(hash(&token)).exec(&state.db).await?;
    }
    Ok(redirect("/", &[set_cookie(&state.oauth, SESSION_COOKIE, "", "/", 0)]))
}

/// The signed in user, from the session cookie. Rejects with 401 when there is none.
pub struct CurrentUser(pub user::Model);

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = cookie(&parts.headers, SESSION_COOKIE).ok_or(ApiError::Unauthorized)?;
        let found = session::Entity::find_by_id(hash(&token)).find_also_related(user::Entity).one(&state.db).await?;
        match found {
            Some((s, Some(u))) if s.expires_at > Utc::now() => Ok(Self(u)),
            _ => Err(ApiError::Unauthorized),
        }
    }
}
