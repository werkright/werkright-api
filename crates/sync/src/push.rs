use anyhow::{Result, bail};
use std::io::Write;
use std::collections::HashMap;
use werkright_core::job::{IngestResult, ScopeState, Snapshot};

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
        let r = self.client.get(format!("{}/internal/sources/{source}/scopes", self.url)).header("x-internal-token", &self.token).send().await?;
        let status = r.status();
        if !status.is_success() {
            bail!("scopes {status}: {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        }
        Ok(r.json().await?)
    }
}
