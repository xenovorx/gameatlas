//! What the pack needs from the level files: spawn points, map volumes, and the Blueprint world
//! objects (chests, camps...) with their positions. Positions are Unreal centimetres, Z up.

use crate::iostore::Store;
use crate::props::PropReader;
use crate::reader::Reader;
use crate::usmap::Usmap;
use crate::zen::{ObjectKind, Package, ScriptObjects, join_name};
use anyhow::{Context, Result};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Where something stands, and in which level file (path below `Content/`).
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub alias: String,
    pub level: String,
    pub location: [f64; 3],
    /// A Blueprint actor naming several aliases (a controller): its position is less trustworthy.
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    pub map_alias: String,
    pub level: String,
    pub location: [f64; 3],
    pub scale: [f64; 3],
}

#[derive(Debug, Default)]
pub struct Levels {
    pub level_paths: Vec<String>,
    pub spawn_points: Vec<Placement>,
    pub actors: Vec<Placement>,
    pub volumes: Vec<Volume>,
    /// Packages or exports that could not be decoded (skipped).
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub location: [f64; 3],
    /// Pitch, yaw, roll in degrees.
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
}

impl Transform {
    /// A point of this component's space in its parent's space (`FRotationMatrix`).
    pub fn apply(&self, v: [f64; 3]) -> [f64; 3] {
        let [(sp, cp), (sy, cy), (sr, cr)] = self.rotation.map(|a| a.to_radians().sin_cos());
        let axes = [
            [cp * cy, cp * sy, sp],
            [sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp],
            [-(cr * sp * cy + sr * sy), cy * sr - cr * sp * sy, cr * cp],
        ];
        std::array::from_fn(|j| self.location[j] + (0..3).map(|i| v[i] * self.scale[i] * axes[i][j]).sum::<f64>())
    }
}

fn vector(props: &Map<String, Value>, name: &str, default: f64) -> [f64; 3] {
    let v = props.get(name).and_then(Value::as_array);
    std::array::from_fn(|i| v.and_then(|v| v.get(i)?.as_f64()).unwrap_or(default))
}

/// An object reference property: positive values are export number + 1.
fn export_ref(props: &Map<String, Value>, name: &str) -> Option<usize> {
    usize::try_from(props.get(name)?.as_i64()?).ok()?.checked_sub(1)
}

struct Level<'a> {
    pkg: &'a Package,
    usmap: &'a Usmap,
    script: &'a ScriptObjects,
}

impl Level<'_> {
    fn native_class(&self, i: usize) -> Option<&str> {
        let class = self.pkg.exports.get(i)?.class;
        (class.kind() == ObjectKind::ScriptImport).then(|| self.script.name(class)).flatten()
    }

    fn props(&self, i: usize) -> Result<Map<String, Value>> {
        let class = self.native_class(i).context("not a native class")?;
        PropReader::export(self.pkg, self.usmap, i)?.properties(class)
    }

    fn relative(props: &Map<String, Value>) -> Transform {
        Transform {
            location: vector(props, "RelativeLocation", 0.0),
            rotation: vector(props, "RelativeRotation", 0.0),
            scale: vector(props, "RelativeScale3D", 1.0),
        }
    }

    /// World position and scale of a scene component, following `AttachParent`.
    fn world(&self, i: usize) -> Result<([f64; 3], [f64; 3])> {
        let props = self.props(i)?;
        let own = Self::relative(&props);
        let (mut location, mut scale) = (own.location, own.scale);
        let mut parent = export_ref(&props, "AttachParent");
        for _ in 0..8 {
            let Some(p) = parent else { break };
            let props = self.props(p)?;
            let t = Self::relative(&props);
            location = t.apply(location);
            scale = std::array::from_fn(|k| scale[k] * t.scale[k]);
            parent = export_ref(&props, "AttachParent");
        }
        Ok((location, scale))
    }

    /// A Blueprint actor's position: its own root component (native, so it can be decoded).
    fn root_location(&self, children: &[usize]) -> Option<[f64; 3]> {
        let root = children.iter().copied().find(|&c| {
            let Ok(props) = self.props(c) else { return false };
            (props.contains_key("RelativeLocation") || props.contains_key("RelativeRotation"))
                && !export_ref(&props, "AttachParent").is_some_and(|p| children.contains(&p))
        })?;
        Some(self.world(root).ok()?.0)
    }
}

/// The table keys, indexed to recognise them as `FName`s (`X_5` is stored as `X` with number 6,
/// `X_075` as the whole string).
pub struct Aliases<'a> {
    keys: &'a HashSet<String>,
    bases: HashSet<&'a str>,
}

impl<'a> Aliases<'a> {
    pub fn new(keys: &'a HashSet<String>) -> Self {
        let mut bases: HashSet<&str> = keys.iter().map(String::as_str).collect();
        for k in keys {
            if let Some((base, n)) = k.rsplit_once('_')
                && n.parse::<u32>().is_ok_and(|v| v.to_string() == n)
            {
                bases.insert(base);
            }
        }
        Aliases { keys, bases }
    }

    /// Every alias spelled by an `FName` (index, number) anywhere in `blob`.
    pub fn find(&self, blob: &[u8], names: &[String]) -> BTreeSet<String> {
        let candidate: Vec<bool> = names.iter().map(|n| self.bases.contains(n.as_str())).collect();
        let mut hits = BTreeSet::new();
        for w in blob.windows(8) {
            let mut r = Reader::new(w);
            let (Ok(index), Ok(number)) = (r.u32(), r.u32()) else { continue };
            let index = (index & 0x3fff_ffff) as usize;
            if number > 100_000 || !candidate.get(index).copied().unwrap_or(false) {
                continue;
            }
            let alias = join_name(&names[index], number);
            if self.keys.contains(&alias) {
                hits.insert(alias);
            }
        }
        hits
    }
}

fn scan_level(level: &Level, path: &str, aliases: &Aliases, out: &mut Levels) {
    let pkg = level.pkg;
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, e) in pkg.exports.iter().enumerate() {
        if let Some(outer) = e.outer.export() {
            children.entry(outer).or_default().push(i);
        }
    }
    let short = path.split_once("/Content/").map_or(path, |(_, p)| p);
    for (i, e) in pkg.exports.iter().enumerate() {
        match level.native_class(i) {
            Some(class @ ("SBSpawnPoint" | "SBWorldMapVolume")) => {
                let result = (|| -> Result<()> {
                    let props = level.props(i)?;
                    let (location, scale) = level.world(export_ref(&props, "RootComponent").context("no root component")?)?;
                    let text = |k: &str| props.get(k).and_then(Value::as_str).map(str::to_owned);
                    if class == "SBSpawnPoint" {
                        if let Some(alias) = text("SpawnPointName") {
                            out.spawn_points.push(Placement { alias, level: short.into(), location, shared: false });
                        }
                    } else {
                        let map_alias = text("MapAlias").context("map volume without MapAlias")?;
                        out.volumes.push(Volume { map_alias, level: short.into(), location, scale });
                    }
                    Ok(())
                })();
                if let Err(err) = result {
                    out.failed.push(format!("{short} {}: {err:#}", e.name));
                }
            }
            // Blueprint classes live in other packages: look for the alias in the raw bytes.
            None if e.class.kind() == ObjectKind::PackageImport => {
                let Ok(blob) = pkg.export_data(i) else { continue };
                let hits = aliases.find(blob, &pkg.names);
                if hits.is_empty() {
                    continue;
                }
                let Some(location) = level.root_location(children.get(&i).map_or(&[][..], Vec::as_slice)) else { continue };
                let shared = hits.len() > 1;
                out.actors.extend(hits.into_iter().map(|alias| Placement { alias, level: short.into(), location, shared }));
            }
            _ => {}
        }
    }
}

/// Read every `.umap`. `keys` are the aliases the data tables know.
pub fn scan(store: &mut Store, usmap: &Usmap, keys: &HashSet<String>) -> Result<Levels> {
    let script = ScriptObjects::load(store)?;
    let aliases = Aliases::new(keys);
    let paths: Vec<String> = store.paths().iter().filter(|p| p.ends_with(".umap")).map(|p| p.to_string()).collect();
    let mut out = Levels::default();
    for path in &paths {
        out.level_paths.push(path.split_once("/Content/").map_or(path.as_str(), |(_, p)| p).to_string());
        match store.read(path).and_then(Package::parse) {
            Ok(pkg) => scan_level(&Level { pkg: &pkg, usmap, script: &script }, path, &aliases, &mut out),
            Err(e) => out.failed.push(format!("{path}: {e:#}")),
        }
    }
    Ok(out)
}
