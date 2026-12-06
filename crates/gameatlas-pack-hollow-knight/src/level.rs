//! One scene file (`levelN`): its tilemap size, the objects the save tracks, bench spots and doors to other scenes.
//!
//! Hollow Knight's build has no type trees, so script fields are read by hand from the bytes after `m_Name`
//! ([`gameatlas_unity::SerializedFile::read_prefix`]); only the few needed here.

use crate::fsm::{self, Variables};
use anyhow::{Context, Result};
use gameatlas_unity::{Assets, ObjRef, class};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A scene object that the save can mark done (or a geo rock).
#[derive(Debug, Clone)]
pub struct Tracked {
    /// The GameObject's name.
    pub name: String,
    /// `Parent/Child/Name` in the scene.
    pub path: String,
    /// Scene position (world units = tiles), x right, y up.
    pub pos: [f64; 2],
    /// `PersistentBoolItem` id (the save's `persistentBoolItems[].id`), if the object has one.
    pub pbi: Option<String>,
    pub geo_rock: bool,
    /// Variables of its PlayMaker FSMs (shinies: what they give), merged.
    pub vars: Option<Variables>,
}

#[derive(Debug, Clone, Default)]
pub struct Level {
    pub scene: String,
    /// `tk2dTileMap` width and height in tiles (= world units).
    pub tilemap: Option<[u32; 2]>,
    pub tracked: Vec<Tracked>,
    /// Bench objects (the save's `respawnMarkerName`) by name, scene position.
    pub spots: BTreeMap<String, [f64; 2]>,
    /// Doors and edges to other scenes, where the target is written in the scene (some doors get theirs from
    /// PlayMaker at run time and aren't listed).
    pub gates: Vec<Gate>,
    /// Every door and edge (`TransitionPoint`) by name, scene position: where a gate from elsewhere arrives.
    pub doors: BTreeMap<String, [f64; 2]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gate {
    pub target: String,
    /// The door in the target scene it arrives at (`entryPoint`).
    pub entry: String,
    pub pos: [f64; 2],
}

fn read_string(b: &[u8], p: &mut usize) -> Option<String> {
    let n = u32::from_le_bytes(b.get(*p..*p + 4)?.try_into().ok()?) as usize;
    let s = std::str::from_utf8(b.get(*p + 4..*p + 4 + n)?).ok()?.to_string();
    *p = (*p + 4 + n + 3) & !3;
    Some(s)
}

/// `tk2dTileMap` after `m_Name`: `editorDataGUID` string, three PPtrs (12 bytes each), `spriteCollectionKey`, then
/// `width`, `height`, `partitionSizeX`, `partitionSizeY`.
pub fn tilemap_size(raw: &[u8]) -> Option<[u32; 2]> {
    let mut p = 0;
    read_string(raw, &mut p)?;
    p += 36 + 4;
    let w = |o: usize| raw.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let (width, height, px, py) = (w(p)?, w(p + 4)?, w(p + 8)?, w(p + 12)?);
    let sane = |v: u32| (1..5000).contains(&v);
    (sane(width) && sane(height) && px == py && px.is_power_of_two() && px <= 256).then_some([width, height])
}

/// `PersistentBoolItem` after `m_Name`: `persistentBoolData { id, sceneName, … }`; an empty id means the object's
/// name (the game fills it in at start).
pub fn pbi_id(raw: &[u8]) -> Option<String> {
    let mut p = 0;
    read_string(raw, &mut p).filter(|s| !s.is_empty())
}

/// A `TransitionPoint`'s `targetScene` and `entryPoint`: the first length-prefixed string that names a scene (looked
/// for at every byte: the bools before it are not always padded) and the string after it.
fn target_scene(raw: &[u8], scenes: &HashSet<String>) -> Option<(String, String)> {
    let mut p = 0;
    while p + 4 <= raw.len() {
        let n = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
        if (3..64).contains(&n)
            && let Some(s) = raw.get(p + 4..p + 4 + n).and_then(|b| std::str::from_utf8(b).ok())
            && scenes.contains(s)
        {
            let mut q = p + 4 + n;
            q = q.next_multiple_of(4);
            let entry = read_string(raw, &mut q).unwrap_or_default();
            return Some((s.to_string(), entry));
        }
        p += 1;
    }
    None
}

/// Script names by MonoScript reference, so each MonoScript is read once per level.
struct Scripts<'a> {
    a: &'a Assets,
    cache: HashMap<(usize, i64), Option<String>>,
}

impl Scripts<'_> {
    fn name(&mut self, mb: ObjRef) -> Option<String> {
        let f = &self.a.files[mb.file];
        let (v, _) = f.read_prefix(f.object(mb.path_id)?).ok()?;
        let p = v.pptr_of("m_Script").ok()?;
        let target = self.a.resolve(mb.file, p)?;
        self.cache
            .entry((target.file, target.path_id))
            .or_insert_with(|| self.a.read(target).ok().and_then(|s| s.str_of("m_ClassName").ok().map(str::to_string)))
            .clone()
    }
}

fn merge(into: &mut Option<Variables>, v: Variables) {
    match into {
        None => *into = Some(v),
        Some(m) => {
            m.floats.extend(v.floats);
            m.ints.extend(v.ints);
            m.bools.extend(v.bools);
            for (k, s) in v.strings {
                if !s.is_empty() || !m.strings.contains_key(&k) {
                    m.strings.insert(k, s);
                }
            }
        }
    }
}

/// Read one level. `a` holds `globalgamemanagers.assets` (the MonoScripts) and the level, `file` is the level.
pub fn scan(a: &Assets, file: usize, scene: &str, scenes: &HashSet<String>) -> Result<Level> {
    let mut level = Level { scene: scene.to_string(), ..Level::default() };
    let mut scripts = Scripts { a, cache: HashMap::new() };
    let f = &a.files[file];
    for o in a.scene_objects(file).with_context(|| format!("{scene}: objects"))? {
        let g = a.game_object(o.game_object)?;
        let pos = { let p = o.position(); [p[0], p[1]] };
        let (mut pbi, mut geo_rock, mut bench, mut vars) = (None, false, false, None);
        let (mut gate, mut door) = (None, false);
        for c in g.components.iter().filter_map(|p| a.resolve(file, *p)) {
            if c.file != file || a.info(c).map(|i| i.class_id) != Some(class::MONO_BEHAVIOUR) {
                continue;
            }
            let Some(script) = scripts.name(c) else { continue };
            let raw = || f.object(c.path_id).and_then(|i| f.read_prefix(i).ok()).map(|(_, r)| r);
            match script.as_str() {
                "tk2dTileMap" if level.tilemap.is_none() => level.tilemap = raw().and_then(tilemap_size),
                "PersistentBoolItem" => pbi = Some(raw().and_then(pbi_id).unwrap_or_else(|| g.name.clone())),
                "GeoRock" => geo_rock = true,
                "RestBench" => bench = true,
                "TransitionPoint" => {
                    door = true;
                    gate = raw().and_then(|r| target_scene(r, scenes));
                }
                "PlayMakerFSM" => {
                    if let Some(v) = raw().and_then(fsm::variables) {
                        merge(&mut vars, v);
                    }
                }
                _ => {}
            }
        }
        if bench {
            level.spots.entry(g.name.clone()).or_insert(pos);
        }
        if door {
            level.doors.entry(g.name.clone()).or_insert(pos);
        }
        if let Some((target, entry)) = gate
            && target != scene
        {
            level.gates.push(Gate { target, entry, pos });
        }
        // FSM variables too: some pickups have no PersistentBoolItem and are done by the player bool they set
        // (`pd:<bool>`, e.g. Grubberfly's Elegy). `items::classify` drops the FSMs that aren't pickups.
        if pbi.is_some() || geo_rock || vars.is_some() {
            level.tracked.push(Tracked { name: g.name.clone(), path: o.path.clone(), pos, pbi, geo_rock, vars });
        }
    }
    level.tracked.sort_by(|x, y| x.path.cmp(&y.path));
    Ok(level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilemap_bytes() {
        // As Crossroads_01 has it: GUID, three PPtrs, key, 100 × 42, partitions 32.
        let mut raw = vec![32, 0, 0, 0];
        raw.extend(b"4dd69630363c99c4eb85387b7a786b30");
        raw.extend([0u8; 36]);
        raw.extend(0x23f72e14u32.to_le_bytes());
        for v in [100u32, 42, 32, 32, 1] {
            raw.extend(v.to_le_bytes());
        }
        assert_eq!(tilemap_size(&raw), Some([100, 42]));
        raw[84] = 3; // partition 3: not a tilemap
        assert_eq!(tilemap_size(&raw), None);
    }

    #[test]
    fn pbi_and_gate_strings() {
        assert_eq!(pbi_id(&[0u8; 24]), None);
        let mut raw = vec![5, 0, 0, 0];
        raw.extend(b"Chest\0\0\0");
        raw.extend([0u8; 16]);
        assert_eq!(pbi_id(&raw).as_deref(), Some("Chest"));
        let scenes: HashSet<String> = ["Crossroads_01".to_string()].into();
        let mut raw = vec![0u8; 8];
        raw.extend(4u32.to_le_bytes());
        raw.extend(b"left");
        raw.extend(13u32.to_le_bytes());
        raw.extend(b"Crossroads_01\0\0\0");
        raw.extend(5u32.to_le_bytes());
        raw.extend(b"left1\0\0\0");
        assert_eq!(target_scene(&raw, &scenes), Some(("Crossroads_01".into(), "left1".into())));
    }
}
