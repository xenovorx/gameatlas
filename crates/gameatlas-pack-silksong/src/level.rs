//! What one scene contributes: its tilemap size, pickups (`CollectableItemPickup` → the item asset in another
//! bundle, resolved later), persistent world items (`PersistentBoolItem` named `Heart Piece`, `Silk Spool`), doors
//! (`TransitionPoint`) and respawn points (`RespawnMarker`, e.g. a bench's `RestBench`).

use crate::scene::{self, Link};
use anyhow::Result;
use gameatlas_unity::{ObjRef, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A pickup: the item comes from another bundle, so it is resolved after every scene is read.
#[derive(Debug, Clone)]
pub struct Pickup {
    pub path: String,
    pub pos: [f64; 2],
    pub item: Option<Link>,
    /// The pickup's own `playerDataBool`.
    pub pd_bool: String,
    /// The save flag from its `PersistentBoolItem`: `(scene, id)`.
    pub persistent: Option<(String, String)>,
}

/// A `PersistentBoolItem` that is itself a collectible (no pickup script).
#[derive(Debug, Clone)]
pub struct WorldItem {
    /// The object's name without a ` (n)` copy number.
    pub kind: String,
    pub path: String,
    pub pos: [f64; 2],
    pub scene: String,
    pub id: String,
}

#[derive(Debug, Clone)]
pub struct Gate {
    pub target: String,
    pub entry: String,
    pub pos: [f64; 2],
}

#[derive(Debug, Default)]
pub struct Level {
    pub scene: String,
    pub tilemap: Option<[u32; 2]>,
    pub pickups: Vec<Pickup>,
    pub world_items: Vec<WorldItem>,
    pub gates: Vec<Gate>,
    /// Door object name → position (where `entryPoint` arrives).
    pub doors: HashMap<String, [f64; 2]>,
    /// Respawn object name → position (the save's `respawnMarkerName`).
    pub spots: Vec<(String, [f64; 2])>,
}

/// `PersistentBoolItem` objects that are collectibles in their own right.
pub const WORLD_ITEMS: [&str; 2] = ["Heart Piece", "Silk Spool"];

fn strip_copy(name: &str) -> &str {
    match name.rfind(" (") {
        Some(i) if name.ends_with(')') && name[i + 2..name.len() - 1].chars().all(|c| c.is_ascii_digit()) => &name[..i],
        _ => name,
    }
}

/// A `PersistentBoolItem`'s save key: `itemData.SceneName`/`ID`, each defaulting to the scene and object name.
fn persistent_key(v: &Value, scene: &str, object: &str) -> (String, String) {
    let data = v.get("itemData");
    let get = |k: &str| data.and_then(|d| d.get(k)).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    (get("SceneName").unwrap_or_else(|| scene.to_string()), get("ID").unwrap_or_else(|| object.to_string()))
}

pub fn scan(path: &Path, monoscripts: &[u8]) -> Result<Level> {
    let want: HashSet<&str> = ["CollectableItemPickup", "PersistentBoolItem", "TransitionPoint", "RespawnMarker"].into();
    let fields: HashSet<&str> = ["CollectableItemPickup", "PersistentBoolItem", "TransitionPoint"].into();
    let (a, file, sc) = scene::scan(path, monoscripts, &want, &fields)?;
    let scene = sc.name.clone();
    let mut l = Level { scene: scene.clone(), tilemap: sc.tilemap, ..Level::default() };

    // PersistentBoolItems by their MonoBehaviour, to follow a pickup's `persistent`.
    let mut pbis: HashMap<ObjRef, (String, String)> = HashMap::new();
    for bh in sc.behaviours.iter().filter(|b| b.script == "PersistentBoolItem") {
        let key = persistent_key(bh.fields.as_ref().unwrap(), &scene, &bh.name);
        pbis.insert(bh.behaviour, key);
    }
    let mut used = HashSet::new();
    for bh in &sc.behaviours {
        let Some(v) = bh.fields.as_ref() else {
            if bh.script == "RespawnMarker" {
                l.spots.push((bh.name.clone(), bh.pos));
            }
            continue;
        };
        match bh.script.as_str() {
            "CollectableItemPickup" => {
                let persistent = v.pptr_of("persistent").ok().and_then(|p| a.resolve(file, p)).and_then(|r| {
                    used.insert(r);
                    pbis.get(&r).cloned()
                });
                l.pickups.push(Pickup {
                    path: bh.path.clone(),
                    pos: bh.pos,
                    item: v.pptr_of("item").ok().and_then(|p| scene::link(&a, file, p)),
                    pd_bool: v.str_of("playerDataBool").unwrap_or_default().to_string(),
                    persistent,
                });
            }
            "TransitionPoint" => {
                l.doors.insert(bh.name.clone(), bh.pos);
                let target = v.str_of("targetScene").unwrap_or_default();
                if !target.is_empty() {
                    l.gates.push(Gate { target: target.to_string(), entry: v.str_of("entryPoint").unwrap_or_default().to_string(), pos: bh.pos });
                }
            }
            _ => {}
        }
    }
    for bh in sc.behaviours.iter().filter(|b| b.script == "PersistentBoolItem" && !used.contains(&b.behaviour)) {
        let kind = strip_copy(&bh.name);
        if WORLD_ITEMS.contains(&kind) {
            let (s, id) = pbis[&bh.behaviour].clone();
            l.world_items.push(WorldItem { kind: kind.to_string(), path: bh.path.clone(), pos: bh.pos, scene: s, id });
        }
    }
    Ok(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_key_defaults_to_scene_and_object() {
        let empty = Value::Object(vec![("itemData".into(), Value::Object(vec![("ID".into(), Value::String(String::new())), ("SceneName".into(), Value::String(String::new()))]))]);
        assert_eq!(persistent_key(&empty, "Bone_05", "Heart Piece"), ("Bone_05".into(), "Heart Piece".into()));
        let set = Value::Object(vec![("itemData".into(), Value::Object(vec![("ID".into(), Value::String("chest_a".into())), ("SceneName".into(), Value::String("Song_03".into()))]))]);
        assert_eq!(persistent_key(&set, "Bone_05", "Chest"), ("Song_03".into(), "chest_a".into()));
        assert_eq!(strip_copy("Heart Piece (1)"), "Heart Piece");
    }
}
