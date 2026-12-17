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

/// Writes every active revision into `root/<site>-<hash>/`, skipping ones already there, and returns a folder of
/// links named by site so `sites::discover` reads it like a checkout. The
/// revision folders are shared and written once (by hash), the link folder is per call.
pub async fn cache(push: &Push, root: &Path) -> Result<PathBuf> {
    let active = push.active_specs().await?;
    std::fs::create_dir_all(root)?;
    // Each call gets its own folder of links, runs in parallel must not see one rebuilt under them.
    for entry in std::fs::read_dir(root)?.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > std::time::Duration::from_secs(86_400));
        if old && entry.file_name().to_string_lossy().starts_with("current-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let current = root.join(format!("current-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    // A container restarts with pid 1 again and keeps its files, so a folder by this name is a dead process's.
    let _ = std::fs::remove_dir_all(&current);
    std::fs::create_dir_all(&current)?;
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
        std::os::unix::fs::symlink(&stored, current.join(&a.site))?;
    }
    Ok(current)
}
