use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Region {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default)]
    pub iso: Option<String>,
    #[serde(default)]
    pub rules: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub occupation_codes: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Market {
    pub id: String,
    pub region: String,
    pub group: String,
    pub languages: Vec<String>,
    pub currency: String,
    #[serde(default)]
    pub pay: serde_json::Value,
    #[serde(default)]
    pub legal: serde_json::Value,
    #[serde(default)]
    pub contract_types: Vec<String>,
    #[serde(default = "draft")]
    pub status: String,
}

fn draft() -> String {
    "draft".into()
}

/// One source is a generic adapter type plus its parameters, so most new boards are config only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub legal: String,
    #[serde(default)]
    pub markets: Vec<String>,
    #[serde(default = "every_hour")]
    pub interval_minutes: u32,
    /// Share of the previous count a run may lose before the source is quarantined instead of closing jobs.
    #[serde(default = "max_drop")]
    pub max_drop: f32,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub params: serde_json::Map<String, serde_json::Value>,
}

fn every_hour() -> u32 {
    60
}
fn max_drop() -> f32 {
    0.5
}

impl Source {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
    pub fn meta(&self) -> crate::job::SourceMeta {
        crate::job::SourceMeta { id: self.id.clone(), kind: self.kind.clone(), legal: self.legal.clone(), interval_minutes: self.interval_minutes, max_drop: self.max_drop }
    }
    pub fn param_str(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(|v| v.as_str())
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub regions: Vec<Region>,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub markets: Vec<Market>,
    #[serde(default)]
    pub sources: Vec<Source>,
}

impl Registry {
    /// Reads every yml file of each dir in order, later files add to or replace entries by id.
    pub fn load(dirs: &[&Path]) -> Result<Self> {
        let mut out = Registry::default();
        for dir in dirs {
            if !dir.exists() {
                continue;
            }
            let mut files: Vec<_> = std::fs::read_dir(dir)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "yml" || x == "yaml"))
                .collect();
            files.sort();
            for f in files {
                let text = std::fs::read_to_string(&f)?;
                let part: Registry = serde_yaml_ng::from_str(&text).with_context(|| f.display().to_string())?;
                merge(&mut out.regions, part.regions, |x| x.id.clone());
                merge(&mut out.groups, part.groups, |x| x.id.clone());
                merge(&mut out.markets, part.markets, |x| x.id.clone());
                merge(&mut out.sources, part.sources, |x| x.id.clone());
            }
        }
        Ok(out)
    }
}

fn merge<T>(into: &mut Vec<T>, items: Vec<T>, key: impl Fn(&T) -> String) {
    for it in items {
        let k = key(&it);
        match into.iter().position(|x| key(x) == k) {
            Some(i) => into[i] = it,
            None => into.push(it),
        }
    }
}
