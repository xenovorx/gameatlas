//! `waypoints.json` storage, one file per game and save slot, written atomically.

use anyhow::{Context, Result};
use gameatlas_protocol::WaypointState;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct WaypointStore {
    root: PathBuf,
}

impl WaypointStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `<root>/<game_id>/<slot or "default">/waypoints.json`.
    pub fn path(&self, game_id: &str, slot: Option<&str>) -> PathBuf {
        self.root.join(safe_name(game_id)).join(safe_name(slot.unwrap_or("default"))).join("waypoints.json")
    }

    pub fn load(&self, game_id: &str, slot: Option<&str>) -> Result<WaypointState> {
        let path = self.path(game_id, slot);
        let mut state = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => WaypointState::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        state.game_id = game_id.to_string();
        state.profile_slot = slot.map(str::to_string);
        Ok(state)
    }

    pub fn save(&self, state: &WaypointState) -> Result<PathBuf> {
        let path = self.path(&state.game_id, state.profile_slot.as_deref());
        write_atomic(&path, &serde_json::to_vec_pretty(state)?)?;
        Ok(path)
    }
}

/// Write to a temporary file beside `path`, then rename over it, so readers never see half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("file")));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn safe_name(s: &str) -> String {
    let cleaned: String =
        s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '_') { "_".into() } else { cleaned }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gameatlas_protocol::Pin;

    #[test]
    fn roundtrip_per_slot() {
        let dir = tempfile::tempdir().unwrap();
        let store = WaypointStore::new(dir.path());
        let mut w = store.load("demo", Some("01")).unwrap();
        assert!(w.user_pins.is_empty());
        w.user_pins.push(Pin {
            id: "p1".into(),
            scene_id: "field".into(),
            floor_id: None,
            coords: [1.0, 0.0, 2.0],
            kind: Some("star".into()),
            label: None,
            marker_id: None,
        });
        store.save(&w).unwrap();
        assert_eq!(store.load("demo", Some("01")).unwrap().user_pins.len(), 1);
        assert!(store.load("demo", Some("02")).unwrap().user_pins.is_empty());
    }

    #[test]
    fn names_cannot_escape_root() {
        let store = WaypointStore::new("/root-x");
        let p = store.path("../../etc", Some("../x"));
        assert!(p.starts_with("/root-x"));
        assert!(!p.to_string_lossy().contains(".."));
    }
}
