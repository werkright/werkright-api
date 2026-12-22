use anyhow::{Result, bail};
use std::io::Write;
use std::collections::HashMap;
use werkright_core::job::{IngestResult, ScopeState, Snapshot};
use werkright_core::run::{FormJob, RunReport, SourceHealth};
use werkright_core::spec::{ActiveSpec, PushResult, SpecBundle, SpecRevision};

/// Sends snapshots to the API's internal ingest endpoint, gzip compressed, because one board can be tens of MB.
pub struct Push {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl Push {
    pub fn from_env() -> Option<Result<Self>> {
        let base = std::env::var("WR_API_URL").ok().filter(|v| !v.is_empty())?;
        let token = match std::env::var("WR_INTERNAL_TOKEN") {
            Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => return Some(Err(anyhow::anyhow!("WR_API_URL is set but WR_INTERNAL_TOKEN is missing"))),
        };
        let client = match reqwest::Client::builder().timeout(std::time::Duration::from_secs(300)).build() {
            Ok(c) => c,
            Err(e) => return Some(Err(e.into())),
        };
        Some(Ok(Self { client, url: base.trim_end_matches('/').to_string(), token }))
    }

    pub async fn send(&self, snap: &Snapshot) -> Result<IngestResult> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        serde_json::to_writer(&mut gz, snap)?;
        gz.flush()?;
        let body = gz.finish()?;
        let r = self
            .client
            .post(format!("{}/internal/ingest", self.url))
            .header("x-internal-token", &self.token)
            .header("content-type", "application/json")
            .header("content-encoding", "gzip")
            .body(body)
            .send()
            .await?;
        let status = r.status();
        let text = r.text().await?;
        if !status.is_success() && status.as_u16() != 409 {
            bail!("ingest {status}: {}", text.chars().take(300).collect::<String>());
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// Per scope the open external ids and the last snapshot time, so a run skips known details and knows `since`.
    pub async fn scopes(&self, source: &str) -> Result<HashMap<String, ScopeState>> {
        self.get_json(&format!("/internal/sources/{source}/scopes")).await
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let r = self.client.get(format!("{}{path}", self.url)).header("x-internal-token", &self.token).send().await?;
        let status = r.status();
        if !status.is_success() {
            bail!("{path} {status}: {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        }
        Ok(r.json().await?)
    }

    async fn post_json<T: serde::de::DeserializeOwned>(&self, path: &str, body: &impl serde::Serialize) -> Result<T> {
        let r = self.client.post(format!("{}{path}", self.url)).header("x-internal-token", &self.token).json(body).send().await?;
        let status = r.status();
        if !status.is_success() {
            bail!("{path} {status}: {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        }
        Ok(r.json().await?)
    }

    pub async fn spec(&self, bundle: &SpecBundle) -> Result<PushResult> {
        self.post_json("/internal/specs", bundle).await
    }

    pub async fn active_specs(&self) -> Result<Vec<ActiveSpec>> {
        self.get_json("/internal/specs").await
    }

    pub async fn spec_revision(&self, site: &str, revision: i32) -> Result<SpecRevision> {
        self.get_json(&format!("/internal/specs/{site}/{revision}")).await
    }

    /// A few open jobs of a site with the address of their application form, others every hour.
    pub async fn form_jobs(&self, site: &str) -> Result<Vec<FormJob>> {
        self.get_json(&format!("/internal/specs/{site}/jobs")).await
    }

    pub async fn pin(&self, site: &str, revision: Option<i32>) -> Result<ActiveSpec> {
        self.post_json(&format!("/internal/specs/{site}/pin"), &serde_json::json!({ "revision": revision })).await
    }

    pub async fn report(&self, run: &RunReport) -> Result<()> {
        self.post_json("/internal/runs", run).await
    }

    pub async fn health(&self) -> Result<Vec<SourceHealth>> {
        self.get_json("/internal/health").await
    }

    /// Lifts a quarantine of one scope, or of the source and all its scopes.
    pub async fn release(&self, source: &str, scope: Option<&str>) -> Result<u64> {
        self.post_json(&format!("/internal/sources/{source}/release"), &serde_json::json!({ "scope": scope })).await
    }
}
