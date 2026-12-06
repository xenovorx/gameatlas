//! Map Pack loading.
//!
//! A pack is a folder: `manifest.json`, `markers.json` (or the file the manifest names) and the
//! image layers it references. Packs live outside the core repo (only the demo pack ships here).

use anyhow::{Context, Result, bail};
use gameatlas_protocol::{MarkerDef, PackBundle, PackManifest};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Pack {
    pub dir: PathBuf,
    pub bundle: PackBundle,
}

impl Pack {
    pub fn id(&self) -> &str {
        &self.bundle.manifest.id
    }

    /// Resolve a pack-relative asset path, refusing anything that could leave the pack folder.
    pub fn asset_path(&self, rel: &str) -> Option<PathBuf> {
        let rel = Path::new(rel);
        if rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let joined = self.dir.join(rel);
        // Symlinks out of the pack are refused too.
        let real = joined.canonicalize().ok()?;
        let root = self.dir.canonicalize().ok()?;
        (real.starts_with(&root) && real.is_file()).then_some(real)
    }
}

/// Load one pack folder.
pub fn load_pack(dir: &Path) -> Result<Pack> {
    let manifest_path = dir.join("manifest.json");
    let manifest: PackManifest = serde_json::from_slice(
        &std::fs::read(&manifest_path).with_context(|| format!("reading {}", manifest_path.display()))?,
    )
    .with_context(|| format!("parsing {}", manifest_path.display()))?;

    let markers_rel = manifest.markers.clone().unwrap_or_else(|| "markers.json".into());
    let markers_path = dir.join(&markers_rel);
    let markers: Vec<MarkerDef> = if markers_path.is_file() {
        serde_json::from_slice(&std::fs::read(&markers_path)?)
            .with_context(|| format!("parsing {}", markers_path.display()))?
    } else {
        Vec::new()
    };

    let pack = Pack { dir: dir.to_path_buf(), bundle: PackBundle { manifest, markers } };
    validate(&pack)?;
    Ok(pack)
}

fn validate(pack: &Pack) -> Result<()> {
    let m = &pack.bundle.manifest;
    if m.id.is_empty() || m.game_id.is_empty() {
        bail!("pack in {}: `id` and `game_id` must be set", pack.dir.display());
    }
    for scene in &m.scenes {
        for layer in &scene.layers {
            let [[x0, z0], [x1, z1]] = layer.world_bounds;
            if !(x1 > x0 && z1 > z0) {
                bail!("pack {}: layer {} has empty world_bounds", m.id, layer.id);
            }
            if pack.asset_path(&layer.image).is_none() {
                tracing::warn!(pack = %m.id, layer = %layer.id, image = %layer.image, "layer image missing");
            }
            for o in &layer.overlays {
                let [[x0, z0], [x1, z1]] = o.world_bounds;
                if !(x1 > x0 && z1 > z0) {
                    bail!("pack {}: an overlay of layer {} has empty world_bounds", m.id, layer.id);
                }
                if pack.asset_path(&o.image).is_none() {
                    tracing::warn!(pack = %m.id, layer = %layer.id, image = %o.image, "overlay image missing");
                }
            }
        }
    }
    for marker in &pack.bundle.markers {
        if !m.categories.is_empty() && !m.categories.iter().any(|c| c.id == marker.category) {
            tracing::warn!(pack = %m.id, marker = %marker.id, category = %marker.category, "unknown category");
        }
    }
    Ok(())
}

/// Every pack in `packs_dir` (one per subfolder holding a `manifest.json`), sorted by id.
pub fn discover_packs(packs_dir: &Path) -> Result<Vec<Pack>> {
    let mut packs = Vec::new();
    let entries = std::fs::read_dir(packs_dir).with_context(|| format!("reading {}", packs_dir.display()))?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.join("manifest.json").is_file() {
            continue;
        }
        match load_pack(&dir) {
            Ok(p) => packs.push(p),
            Err(e) => tracing::warn!("skipping pack {}: {e:#}", dir.display()),
        }
    }
    // Two folders with the same pack id (e.g. a backup copy `silksong.bak` beside `silksong`): keep the one whose
    // folder is named like the id, else the first by folder name, and say so: which one was used is otherwise a guess.
    let named_like_id = |p: &Pack| p.dir.file_name().is_some_and(|n| n == p.id());
    packs.sort_by(|a, b| a.id().cmp(b.id()).then(named_like_id(b).cmp(&named_like_id(a))).then(a.dir.cmp(&b.dir)));
    packs.dedup_by(|dup, kept| {
        let same = dup.id() == kept.id();
        if same {
            tracing::warn!("pack `{}` is in two folders: using {}, ignoring {}", kept.id(), kept.dir.display(), dup.dir.display());
        }
        same
    });
    Ok(packs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/demo")
    }

    #[test]
    fn a_backup_copy_of_a_pack_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        for (folder, name) in [("demo.bak", "Old copy"), ("demo", "Current"), ("a-copy", "Other copy")] {
            let to = dir.path().join(folder);
            std::fs::create_dir_all(&to).unwrap();
            std::fs::copy(demo_dir().join("markers.json"), to.join("markers.json")).unwrap();
            let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(demo_dir().join("manifest.json")).unwrap()).unwrap();
            m["name"] = name.into();
            std::fs::write(to.join("manifest.json"), m.to_string()).unwrap();
        }
        let packs = discover_packs(dir.path()).unwrap();
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].bundle.manifest.name, "Current");
    }

    #[test]
    fn loads_demo_pack() {
        let p = load_pack(&demo_dir()).unwrap();
        assert_eq!(p.id(), "demo");
        assert!(!p.bundle.manifest.scenes.is_empty());
        assert!(!p.bundle.markers.is_empty());
        for s in &p.bundle.manifest.scenes {
            for l in &s.layers {
                assert!(p.asset_path(&l.image).is_some(), "missing {}", l.image);
            }
        }
    }

    #[test]
    fn asset_path_refuses_escapes() {
        let p = load_pack(&demo_dir()).unwrap();
        assert!(p.asset_path("../../Cargo.toml").is_none());
        assert!(p.asset_path("/etc/passwd").is_none());
        assert!(p.asset_path("").is_none());
        assert!(p.asset_path("manifest.json").is_some());
    }

    #[test]
    fn discover_finds_demo() {
        let packs = discover_packs(&demo_dir().join("..")).unwrap();
        assert!(packs.iter().any(|p| p.id() == "demo"));
    }
}
