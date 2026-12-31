//! Social login (Google, GitHub, Discord) and sessions. The code is exchanged server to server, so
//! the provider's user endpoint is trusted without validating an ID token.

use crate::error::{ApiError, ApiResult};
use chrono::{Duration, Utc};
use entity::{session, user};
use oauth2::basic::BasicClient;
use oauth2::{
    AsyncHttpClient, AuthType, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet, HttpRequest, HttpResponse,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse, TokenUrl,
};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait, DatabaseConnection, EntityTrait};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::pin::Pin;

pub const SESSION_DAYS: i64 = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Google,
    Github,
    Discord,
}

impl Provider {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "google" => Some(Self::Google),
            "github" => Some(Self::Github),
            "discord" => Some(Self::Discord),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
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

    fn client(&self, p: Provider) -> Option<BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>> {
        let (_, id, secret) = self.clients.iter().find(|(q, _, _)| *q == p)?;
        Some(
            BasicClient::new(ClientId::new(id.clone()))
                .set_client_secret(ClientSecret::new(secret.clone()))
                .set_auth_uri(AuthUrl::new(p.authorize_url().into()).ok()?)
                .set_token_uri(TokenUrl::new(p.token_url().into()).ok()?)
                .set_redirect_uri(RedirectUrl::new(format!("{}/auth/{}/callback", self.public_url, p.name())).ok()?)
                .set_auth_type(AuthType::RequestBody),
        )
    }

    /// The provider's consent URL plus the state and PKCE verifier the callback must present again.
    pub fn authorize(&self, p: Provider) -> Option<Authorize> {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state) = self
            .client(p)?
            .authorize_url(CsrfToken::new_random)
            .add_scopes(p.scope().split(' ').map(|s| Scope::new(s.into())))
            .add_extra_param("prompt", if p == Provider::Google { "select_account" } else { "consent" })
            .set_pkce_challenge(challenge)
            .url();
        Some(Authorize { url: url.into(), state: state.into_secret(), verifier: verifier.into_secret() })
    }

    pub fn secure(&self) -> bool {
        self.public_url.starts_with("https://")
    }
}

pub struct Authorize {
    pub url: String,
    pub state: String,
    pub verifier: String,
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token))
}

/// What the providers tell us about the person, normalized.
pub struct Profile {
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub avatar: Option<String>,
}

/// oauth2 ships an adapter for reqwest 0.12 only, this one reuses our 0.13 client.
struct Http(reqwest::Client);

impl<'c> AsyncHttpClient<'c> for Http {
    type Error = reqwest::Error;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, reqwest::Error>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let response = self.0.execute(request.try_into()?).await?;
            let (status, headers) = (response.status(), response.headers().clone());
            let mut out = HttpResponse::new(response.bytes().await?.to_vec());
            *out.status_mut() = status;
            *out.headers_mut() = headers;
            Ok(out)
        })
    }
}

pub async fn fetch_profile(http: &reqwest::Client, oauth: &OAuthConfig, p: Provider, code: String, verifier: String) -> ApiResult<Profile> {
    let client = oauth.client(p).ok_or(ApiError::NotFound)?;
    let token = client
        .exchange_code(AuthorizationCode::new(code))
        .set_pkce_verifier(PkceCodeVerifier::new(verifier))
        .request_async(&Http(http.clone()))
        .await
        .map_err(|e| {
            tracing::warn!("oauth token exchange: {e}");
            ApiError::Unauthorized
        })?;
    let access = token.access_token().secret();
    let get = |url: &str| http.get(url).bearer_auth(access).header("accept", "application/json");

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
            Ok(Profile { email: d.email.filter(|_| d.verified == Some(true)), name: d.global_name.or(Some(d.username)), avatar, subject: d.id })
        }
    }
}

fn upstream(e: reqwest::Error) -> ApiError {
    tracing::warn!("oauth provider: {e}");
    ApiError::Unauthorized
}

/// Opens a session and returns the token for the cookie, only its hash is stored.
pub async fn open_session(db: &DatabaseConnection, user_id: i64) -> ApiResult<String> {
    let token = CsrfToken::new_random_len(32).into_secret();
    session::ActiveModel {
        id: Set(hash(&token)),
        user_id: Set(user_id),
        expires_at: Set((Utc::now() + Duration::days(SESSION_DAYS)).fixed_offset()),
        ..Default::default()
    }
    .insert(db)
    .await?;
    Ok(token)
}

pub async fn close_session(db: &DatabaseConnection, token: &str) -> ApiResult<()> {
    session::Entity::delete_by_id(hash(token)).exec(db).await?;
    Ok(())
}

/// The user behind a session token, none when it is unknown or expired. A session in use goes on, moved at most once a day.
pub async fn session_user(db: &DatabaseConnection, token: &str) -> ApiResult<Option<user::Model>> {
    let found = session::Entity::find_by_id(hash(token)).find_also_related(user::Entity).one(db).await?;
    Ok(match found {
        Some((s, Some(u))) if s.expires_at > Utc::now() => {
            if s.expires_at < Utc::now() + Duration::days(SESSION_DAYS - 1) {
                session::ActiveModel { id: Set(s.id), expires_at: Set((Utc::now() + Duration::days(SESSION_DAYS)).fixed_offset()), ..Default::default() }.update(db).await?;
            }
            Some(u)
        }
        _ => None,
    })
}
