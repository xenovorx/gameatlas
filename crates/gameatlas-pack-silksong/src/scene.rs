//! One scene bundle: its tilemap size, and every MonoBehaviour of the scripts we care about, with its GameObject's
//! hierarchy path and world position. Silksong's bundles keep their type trees, so the scripts' fields are read
//! by name.

use anyhow::{Context, Result};
use gameatlas_unity::{Assets, ObjRef, PPtr, Value, class};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A reference out of the scene to an asset in another bundle: the inner file (`CAB-<hash>`) and the path id.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Link {
    pub cab: String,
    pub path_id: i64,
}

/// Where a reference from `file` points, as a [`Link`] (`None` for null references and the scene's own objects).
pub fn link(a: &Assets, file: usize, p: PPtr) -> Option<Link> {
    if p.is_null() || p.file_id == 0 {
        return None;
    }
    let ext = a.files[file].externals.get(usize::try_from(p.file_id - 1).ok()?)?;
    Some(Link { cab: ext.file_name(), path_id: p.path_id })
}

/// A MonoBehaviour of interest in a scene.
#[derive(Debug, Clone)]
pub struct Behaviour {
    pub script: String,
    /// The GameObject's name (a persistent item's id when its own is empty).
    pub name: String,
    /// `Parent/Child/Name` from the scene root.
    pub path: String,
    /// World position (scene units = tiles).
    pub pos: [f64; 2],
    /// World scale (x, y).
    pub scale: [f64; 2],
    pub active: bool,
    /// The script's fields (only for scripts asked for with their fields).
    pub fields: Option<Value>,
    /// The object it sits on, to read other components (e.g. a pickup's PersistentBoolItem).
    pub game_object: ObjRef,
    /// The MonoBehaviour itself (other behaviours point at it, e.g. a pickup's `persistent`).
    pub behaviour: ObjRef,
}

#[derive(Debug, Default)]
pub struct SceneScan {
    /// The scene's name as the game spells it (`Bone_01c`), from the bundle's `AssetBundle` object
    /// (`Assets/Scenes/…/Bone_01c.unity`); empty when scanning a file that isn't a scene.
    pub name: String,
    /// `tk2dTileMap` width and height in tiles (= world units).
    pub tilemap: Option<[u32; 2]>,
    pub behaviours: Vec<Behaviour>,
    /// Every script name in the scene with its count (for `--stats`).
    pub scripts: HashMap<String, usize>,
}

/// Load a scene bundle (plus the MonoScripts bundle, already in memory) and scan it.
/// `want` = scripts to return; `fields` = those whose fields are read too.
pub fn scan(path: &Path, monoscripts: &[u8], want: &HashSet<&str>, fields: &HashSet<&str>) -> Result<(Assets, usize, SceneScan)> {
    let mut a = Assets::new();
    a.add("monoscripts.bundle", monoscripts.to_vec())?;
    let files = a.load(path)?;
    // The scene itself; the bundle's other file is `<CAB>.sharedAssets`.
    let file = *files
        .iter()
        .find(|&&i| !a.files[i].name.ends_with(".sharedAssets"))
        .with_context(|| format!("{}: no scene file in the bundle", path.display()))?;
    let mut s = scan_file(&a, file, want, fields)?;
    for &i in &files {
        for o in a.files[i].objects.iter().filter(|o| o.class_id == class::ASSET_BUNDLE) {
            if let Some(p) = unity_path(&a.files[i].read(o)?) {
                s.name = p.rsplit('/').next().unwrap_or(&p).trim_end_matches(".unity").to_string();
            }
        }
    }
    if s.name.is_empty() {
        s.name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    }
    Ok((a, file, s))
}

/// The first string in a value that ends with `.unity` (a scene path in an `AssetBundle`'s container).
fn unity_path(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if s.ends_with(".unity") => Some(s.clone()),
        Value::Object(f) => f.iter().find_map(|(_, v)| unity_path(v)),
        Value::Array(a) => a.iter().find_map(unity_path),
        _ => None,
    }
}

/// Scan one loaded asset file (a scene, or the map bundle's file).
pub fn scan_file(a: &Assets, file: usize, want: &HashSet<&str>, fields: &HashSet<&str>) -> Result<SceneScan> {
    let objects = a.scene_objects(file)?;
    let by_go: HashMap<i64, usize> = objects.iter().enumerate().map(|(i, o)| (o.game_object.path_id, i)).collect();
    let mut s = SceneScan::default();
    let mut names: HashMap<(i32, i64), Option<String>> = HashMap::new();
    let f = &a.files[file];
    for info in f.objects.iter().filter(|o| o.class_id == class::MONO_BEHAVIOUR) {
        let (head, _) = f.read_prefix(info)?;
        let Ok(script) = head.pptr_of("m_Script") else { continue };
        let name = names
            .entry((script.file_id, script.path_id))
            .or_insert_with(|| a.read_ptr(file, script).ok().and_then(|(_, v)| v.str_of("m_ClassName").ok().map(str::to_string)))
            .clone();
        let Some(name) = name else { continue };
        *s.scripts.entry(name.clone()).or_default() += 1;
        if name == "tk2dTileMap" && s.tilemap.is_none() {
            let v = f.read(info)?;
            let (w, h) = (v.i64_of("width")?, v.i64_of("height")?);
            s.tilemap = Some([w.max(0) as u32, h.max(0) as u32]);
            continue;
        }
        if !want.contains(name.as_str()) {
            continue;
        }
        let go: PPtr = head.pptr_of("m_GameObject")?;
        let Some(&oi) = by_go.get(&go.path_id) else { continue };
        let o = &objects[oi];
        let p = o.position();
        s.behaviours.push(Behaviour {
            fields: if fields.contains(name.as_str()) { Some(f.read(info)?) } else { None },
            script: name,
            name: o.name.clone(),
            path: o.path.clone(),
            pos: [p[0], p[1]],
            scale: { let k = o.world.axis_scale(); [k[0], k[1]] },
            active: o.active,
            game_object: o.game_object,
            behaviour: ObjRef { file, path_id: info.path_id },
        });
    }
    Ok(s)
}
