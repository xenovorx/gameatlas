//! Silksong keeps its assets in Addressables bundles (`StreamingAssets/aa/StandaloneLinux64/*.bundle`, scenes in
//! `scenes_scenes_scenes/<scene>.bundle`). A bundle names the bundles it uses by their inner file
//! (`archive:/CAB-<hash>/CAB-<hash>`), so the index maps those names to `.bundle` files, reading only each bundle's
//! header, and [`Bundles::load_with_deps`] loads what an object needs.

use anyhow::{Context, Result, bail};
use gameatlas_unity::{Assets, bundle};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The Addressables folder under a game folder or its `_Data` folder (or that folder itself).
pub fn find_aa(game: &Path) -> Result<PathBuf> {
    let tries = [
        game.to_path_buf(),
        game.join("StreamingAssets/aa/StandaloneLinux64"),
        game.join("StreamingAssets/aa/StandaloneWindows64"),
        game.join("StreamingAssets/aa/StandaloneOSX"),
        game.join("Hollow Knight Silksong_Data/StreamingAssets/aa/StandaloneLinux64"),
        game.join("Hollow Knight Silksong_Data/StreamingAssets/aa/StandaloneWindows64"),
        game.join("Hollow Knight Silksong_Data/StreamingAssets/aa/StandaloneOSX"),
        game.join("Contents/Resources/Data/StreamingAssets/aa/StandaloneOSX"),
    ];
    tries
        .into_iter()
        .find(|d| d.join("maps_assets_all.bundle").is_file())
        .with_context(|| format!("{}: no Silksong data here (looked for StreamingAssets/aa/…/maps_assets_all.bundle)", game.display()))
}

pub struct Bundles {
    pub aa: PathBuf,
    /// Inner file name, lower case (`cab-<hash>`) → bundle file.
    by_cab: HashMap<String, PathBuf>,
    /// Scene name, lower case → scene bundle.
    pub scenes: BTreeMap<String, PathBuf>,
    /// Bundle file → its inner asset files (`cab-<hash>`), to tell whether an [`Assets`] set already has it.
    cabs: HashMap<PathBuf, Vec<String>>,
}

fn cab_key(name: &str) -> String {
    // "archive:/CAB-x/CAB-x" or "CAB-x" or "CAB-x.resS" → "cab-x"
    let last = name.rsplit('/').next().unwrap_or(name);
    last.split('.').next().unwrap_or(last).to_ascii_lowercase()
}

impl Bundles {
    /// Index every bundle in the Addressables folder and its subfolders (headers only: well under a second).
    pub fn index(aa: &Path) -> Result<Self> {
        let mut by_cab = HashMap::new();
        let mut cabs: HashMap<PathBuf, Vec<String>> = HashMap::new();
        let mut scenes = BTreeMap::new();
        let mut files = Vec::new();
        let mut dirs = vec![aa.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).with_context(|| format!("reading {}", d.display()))? {
                let p = e?.path();
                if p.is_dir() { dirs.push(p) } else { files.push(p) }
            }
        }
        for p in files {
            if p.extension().is_none_or(|x| x != "bundle") {
                continue;
            }
            if p.parent().and_then(Path::file_name).is_some_and(|d| d == "scenes_scenes_scenes")
                && let Some(stem) = p.file_stem()
            {
                scenes.insert(stem.to_string_lossy().to_ascii_lowercase(), p.clone());
            }
            for n in bundle::file_names(&p).with_context(|| format!("indexing {}", p.display()))? {
                by_cab.entry(cab_key(&n)).or_insert_with(|| p.clone());
                if !n.contains('.') {
                    cabs.entry(p.clone()).or_default().push(n);
                }
            }
        }
        if by_cab.is_empty() {
            bail!("{}: no bundles", aa.display());
        }
        Ok(Self { aa: aa.to_path_buf(), by_cab, scenes, cabs })
    }

    /// The bundle holding an inner file (`archive:/CAB-…/CAB-…`).
    pub fn bundle_of(&self, external: &str) -> Option<&Path> {
        self.by_cab.get(&cab_key(external)).map(PathBuf::as_path)
    }

    /// Load a bundle into `a` unless it is already there. Returns the indices of its asset files (empty if it
    /// was already loaded).
    pub fn load(&self, a: &mut Assets, path: &Path) -> Result<Vec<usize>> {
        if self.cabs.get(path).is_some_and(|c| c.iter().any(|n| a.file_index(n).is_some())) {
            return Ok(Vec::new());
        }
        a.load(path)
    }

    /// Load the bundle for the MonoScripts (so `script_name` works) and every other bundle `file` names,
    /// whose names match `want` (e.g. `textures_`).
    pub fn load_deps(&self, a: &mut Assets, file: usize, want: impl Fn(&str) -> bool) -> Result<()> {
        let names: Vec<String> = a.files[file].externals.iter().map(|e| e.path.clone()).collect();
        for n in names {
            let Some(b) = self.bundle_of(&n).map(Path::to_path_buf) else { continue };
            let bn = b.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            if bn.ends_with("_monoscripts.bundle") || want(&bn) {
                self.load(a, &b)?;
            }
        }
        Ok(())
    }
}

/// An asset another bundle holds: its fields, and its script's class name if it is a ScriptableObject.
#[derive(Debug, Clone)]
pub struct Linked {
    /// Where the asset is, to follow its references.
    pub obj: gameatlas_unity::ObjRef,
    pub name: String,
    pub script: Option<String>,
    pub value: gameatlas_unity::Value,
}

impl Bundles {
    /// Read the assets the links point at, loading their bundles into `a` (which should hold the MonoScripts
    /// bundle, so ScriptableObjects get their class name). Links whose bundle or object is missing are left out.
    pub fn read_links<'l>(&self, a: &mut Assets, links: impl IntoIterator<Item = &'l crate::scene::Link>) -> Result<HashMap<crate::scene::Link, Linked>> {
        let mut out = HashMap::new();
        for l in links {
            if out.contains_key(l) {
                continue;
            }
            if a.file_index(&l.cab).is_none() {
                let Some(b) = self.bundle_of(&l.cab).map(Path::to_path_buf) else { continue };
                self.load(a, &b)?;
            }
            let Some(file) = a.file_index(&l.cab) else { continue };
            let o = gameatlas_unity::ObjRef { file, path_id: l.path_id };
            if a.info(o).is_none() {
                continue;
            }
            let value = a.read(o)?;
            let script = a.script_name(o);
            let name = value.str_of("m_Name").unwrap_or_default().to_string();
            out.insert(l.clone(), Linked { obj: o, name, script, value });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cab_names() {
        assert_eq!(cab_key("archive:/CAB-268ff8f1/CAB-268ff8f1"), "cab-268ff8f1");
        assert_eq!(cab_key("CAB-268FF8F1.resS"), "cab-268ff8f1");
    }
}
