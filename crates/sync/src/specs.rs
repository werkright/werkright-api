//! Site specs between werkright-sites and the API: `push` publishes a checkout, `cache` materializes the active
//! revisions so a run reads them like a checkout.

use crate::push::Push;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use werkright_core::spec::SpecBundle;

/// One site folder as a bundle: the manifest with flow files pointing at their compiled `.js`, the flows compiled
/// to plain JavaScript, and the tenants file when the manifest names one.
pub fn bundle(folder: &Path) -> Result<SpecBundle> {
    let site = folder.file_name().map(|n| n.to_string_lossy().into_owned()).context("site folder has no name")?;
    let path = folder.join("site.yml");
    let mut manifest_text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let manifest = sitedriver::parse(&manifest_text).with_context(|| path.display().to_string())?;
    let errors: Vec<String> = sitedriver::check(&manifest, Some(folder)).into_iter().filter(|p| !p.warning).map(|p| format!("{}: {}", p.path, p.message)).collect();
    anyhow::ensure!(errors.is_empty(), "{} fails its checks: {}", path.display(), errors.join(", "));
    let mut files = BTreeMap::new();
    for decl in manifest.flows.values() {
        let js_name = Path::new(&decl.file).with_extension("js").to_string_lossy().into_owned();
        if !files.contains_key(&js_name) {
            files.insert(js_name.clone(), sitedriver::ts::load(&folder.join(&decl.file))?);
        }
        if js_name != decl.file {
            manifest_text = manifest_text.replace(&format!("file: {}", decl.file), &format!("file: {js_name}"));
        }
    }
    if let Some(t) = &manifest.tenants {
        let file = folder.join(&t.file);
        files.insert(t.file.clone(), std::fs::read_to_string(&file).with_context(|| file.display().to_string())?);
    }
    Ok(SpecBundle { site, manifest: manifest_text, files })
}

/// Publishes every site folder below `dir`. A folder that fails its checks is reported and left out.
pub async fn push_all(dir: &Path, push: &Push) -> Result<()> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join("site.yml").is_file()).collect();
    folders.sort();
    let (mut created, mut same, mut failed) = (0, 0, 0);
    for folder in folders {
        match bundle(&folder) {
            Ok(b) => {
                let site = b.site.clone();
                let r = push.spec(&b).await?;
                if r.created {
                    created += 1;
                    tracing::info!(%site, revision = r.revision, pinned = r.pinned, "new revision");
                } else {
                    same += 1;
                }
            }
            Err(e) => {
                failed += 1;
                tracing::error!("{e:#}");
            }
        }
    }
    tracing::info!(created, unchanged = same, failed, "specs pushed");
    anyhow::ensure!(failed == 0, "{failed} sites failed their checks");
    Ok(())
}

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Writes every active revision into `root/<site>-<hash>/`, skipping ones already there, and returns those folders.
/// A revision folder is written once and never changed, so runs in parallel can read it.
pub async fn cache(push: &Push, root: &Path) -> Result<Vec<PathBuf>> {
    let active = push.active_specs().await?;
    std::fs::create_dir_all(root)?;
    let mut dirs = Vec::new();
    for a in active {
        let stored = root.join(format!("{}-{}", a.site, &a.hash[..16.min(a.hash.len())]));
        if !stored.join("site.yml").is_file() {
            let rev = push.spec_revision(&a.site, a.revision).await?;
            let tmp = root.join(format!(".{}-{}-{}", a.site, a.revision, NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            std::fs::create_dir_all(&tmp)?;
            std::fs::write(tmp.join("site.yml"), &rev.manifest)?;
            for (name, content) in &rev.files {
                std::fs::write(tmp.join(name), content)?;
            }
            // Another run may have stored the same revision meanwhile, its copy is identical.
            if std::fs::rename(&tmp, &stored).is_err() {
                std::fs::remove_dir_all(&tmp)?;
            }
        }
        dirs.push(stored);
    }
    Ok(dirs)
}
