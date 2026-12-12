//! Stellar Blade save reader: what is done, and where the last camp is.
//!
//! A save is `EVAS` + 4 bytes, then a standard UE 4.26 GVAS file: a header and a list of tagged properties. Only
//! `DataMap_FString`, `DataMap_int32`, `DataMap_SBEnv` and `DataMap_SBItem` are read; everything else is skipped by
//! the size in its tag. The done rules need each object's type and camp, which the save doesn't store: the map
//! pack's `save_rules.toml` has them. The file is only ever read.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

pub const RULES_FILE: &str = "save_rules.toml";

/// The pack's `save_rules.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SaveRules {
    /// Spawn alias of an `env:` marker -> its type.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Camp member alias -> which camp it belongs to.
    #[serde(default)]
    pub camp: BTreeMap<String, CampMember>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CampMember {
    pub camp: String,
    #[serde(rename = "type")]
    pub kind: String,
}

impl SaveRules {
    /// `None` if the pack has no rules file.
    pub fn load(pack_dir: &Path) -> Result<Option<Self>> {
        let path = pack_dir.join(RULES_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?))
    }
}

/// A world object as the save has it.
#[derive(Debug, Default)]
pub struct EnvState {
    /// `EnvStateSlotTag`, e.g. `Open`, `On`, `Closed`.
    pub tag: String,
    pub interacted: bool,
    /// Unreal centimetres, Z up.
    pub location: Option<[f64; 3]>,
}

/// The parts of a save the map uses.
#[derive(Debug, Default)]
pub struct SaveData {
    /// World the save was made in, e.g. `E03_WasteLand_P`.
    pub map_name: Option<String>,
    /// Spawn alias of the last camp.
    pub camp_alias: Option<String>,
    pub play_seconds: Option<i64>,
    /// World objects by spawn alias.
    pub envs: HashMap<String, EnvState>,
    /// Placed pickups that were picked up.
    pub picked: BTreeSet<String>,
    /// Every item ever obtained.
    pub obtained: BTreeSet<String>,
}

/// Whether a world object of type `kind` is done. Types without a rule are never done. `bInteracted` is not used:
/// a locked box that was only tried has it too.
fn env_done(kind: &str, tag: &str) -> bool {
    match kind {
        "Env_SupplyBox_Can01" => false,
        k if k.starts_with("Env_SupplyBox") => matches!(tag, "Open" | "OpenAuto"),
        "Env_RecordsObject"
        | "Env_Corpse_SP"
        | "Env_Corpse_CallPuzzle"
        | "Env_Corpse_Passcode_Hint"
        | "Env_AngelRemains_BodyCore"
        | "Env_AngelRemains_BetaCore" => tag == "On",
        _ => false,
    }
}

/// `Can_001` ... : the only items that are `can:` flags.
fn is_can(item: &str) -> bool {
    item.strip_prefix("Can_").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl SaveData {
    /// The marker flags that are done, sorted.
    pub fn flags(&self, rules: &SaveRules) -> Vec<String> {
        let mut flags = BTreeSet::new();
        for (alias, kind) in &rules.env {
            if self.envs.get(alias).is_some_and(|e| env_done(kind, &e.tag)) {
                flags.insert(format!("env:{alias}"));
            }
        }
        // A camp is done when any of its members shows it was used.
        for (alias, member) in &rules.camp {
            if self.envs.get(alias).is_some_and(|e| e.interacted || (member.kind == "Env_Camp_Chair" && e.tag == "NotFirst")) {
                flags.insert(format!("camp:{}", member.camp));
            }
        }
        flags.extend(self.picked.iter().map(|a| format!("item:{a}")));
        flags.extend(self.obtained.iter().filter(|i| is_can(i)).map(|i| format!("can:{i}")));
        flags.into_iter().collect()
    }

    /// The last camp in GameAtlas coordinates (`[UE_Y, UE_Z, UE_X]` in metres), if the save says where it is.
    pub fn camp_coords(&self) -> Option<[f64; 3]> {
        let [x, y, z] = self.envs.get(self.camp_alias.as_ref()?)?.location?;
        Some([y, z, x].map(|v| v.round() / 100.0))
    }
}

pub fn read_save(path: &Path) -> Result<SaveData> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&bytes).with_context(|| format!("parsing {}", path.display()))
}

/// Parse a whole save. A cut-off file (the game still writing it) is an error, never a partial result.
pub fn parse(bytes: &[u8]) -> Result<SaveData> {
    ensure!(bytes.len() >= 12 && &bytes[..4] == b"EVAS" && &bytes[8..12] == b"GVAS", "not an EVAS + GVAS save");
    let mut r = Reader(&bytes[12..]);
    r.take(4 + 4 + 6 + 4)?; // save version, package version, engine version, changelist
    r.string()?; // engine branch
    r.take(4)?; // custom version format
    let versions = r.count()?;
    r.take(versions.checked_mul(20).context("bad custom version count")?)?;
    r.string()?; // save game class

    let mut save = SaveData::default();
    let (mut env, mut item) = (false, false);
    properties(&mut r, |p| {
        match p.name.as_str() {
            "DataMap_FString" => map(p, |key, value_type, r| {
                ensure!(value_type == "StrProperty" || value_type == "NameProperty", "DataMap_FString holds {value_type}");
                let value = r.string()?;
                match key {
                    "MapName" => save.map_name = Some(value),
                    "CampAlias" => save.camp_alias = Some(value),
                    _ => {}
                }
                Ok(())
            })?,
            "DataMap_int32" => map(p, |key, value_type, r| {
                ensure!(value_type == "IntProperty", "DataMap_int32 holds {value_type}");
                let value = r.i32()?;
                if key == "PlayTime" {
                    save.play_seconds = Some(value.into());
                }
                Ok(())
            })?,
            "DataMap_SBEnv" => {
                env = true;
                map(p, |_, value_type, r| {
                    ensure!(value_type == "StructProperty", "DataMap_SBEnv holds {value_type}");
                    environment(r, &mut save)
                })?
            }
            "DataMap_SBItem" => {
                item = true;
                map(p, |_, value_type, r| {
                    ensure!(value_type == "StructProperty", "DataMap_SBItem holds {value_type}");
                    properties(r, |p| {
                        if p.name == "ItemOtaineSet" {
                            save.obtained.extend(names(p)?);
                        }
                        Ok(())
                    })
                })?
            }
            _ => {}
        }
        Ok(())
    })?;
    ensure!(env && item, "the save has no DataMap_SBEnv / DataMap_SBItem");
    Ok(save)
}

/// One `DataMap_SBEnv` entry: its zones' world objects and pickups.
fn environment(r: &mut Reader, save: &mut SaveData) -> Result<()> {
    properties(r, |p| {
        if p.name != "ZoneContainerList" {
            return Ok(());
        }
        structs(p, |zone| {
            properties(zone, |p| match p.name.as_str() {
                "ZoneEnvStorageList" => structs(p, |r| env_object(r, save)),
                "ZoneEventItemStorageList" => structs(p, |r| pickup(r, save)),
                _ => Ok(()),
            })
        })
    })
}

fn env_object(r: &mut Reader, save: &mut SaveData) -> Result<()> {
    let mut alias = None;
    let mut state = EnvState::default();
    properties(r, |p| {
        match p.name.as_str() {
            "EnvAlias" => alias = Some(p.value.clone().string()?),
            "EnvStateSlotTag" => state.tag = p.value.clone().string()?,
            "ActorLocation" if p.inner == "Vector" => {
                let mut v = p.value.clone();
                state.location = Some([v.f32()?.into(), v.f32()?.into(), v.f32()?.into()]);
            }
            "InteractData" => properties(&mut p.value.clone(), |p| {
                if p.name == "bInteracted" {
                    state.interacted = p.flag;
                }
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    })?;
    if let Some(alias) = alias {
        save.envs.insert(alias, state);
    }
    Ok(())
}

fn pickup(r: &mut Reader, save: &mut SaveData) -> Result<()> {
    let mut alias = None;
    let mut got = false;
    properties(r, |p| {
        match p.name.as_str() {
            "EventSpawnAlias" => alias = Some(p.value.clone().string()?),
            "bGetStorage" => got = p.flag,
            _ => {}
        }
        Ok(())
    })?;
    if let Some(alias) = alias.filter(|_| got) {
        save.picked.insert(alias);
    }
    Ok(())
}

// ---------------------------------------------------------------- GVAS

#[derive(Clone)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "the save ends early");
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into()?)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    fn count(&mut self) -> Result<usize> {
        usize::try_from(self.i32()?).context("negative count")
    }

    /// `FString`: a length with the final NUL; negative means UTF-16.
    fn string(&mut self) -> Result<String> {
        let n = self.i32()?;
        let len = n.unsigned_abs() as usize;
        if n >= 0 {
            let b = self.take(len)?;
            Ok(String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned())
        } else {
            let b = self.take(len.checked_mul(2).context("bad string length")?)?;
            let mut units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            units.pop_if(|u| *u == 0);
            Ok(String::from_utf16_lossy(&units))
        }
    }
}

/// A tagged property: its tag, and exactly the bytes of its value.
struct Property<'a> {
    name: String,
    kind: String,
    /// Struct name, element type or key type, depending on `kind`.
    inner: String,
    /// A map's value type.
    value_type: String,
    /// A `BoolProperty`'s value (it lives in the tag).
    flag: bool,
    value: Reader<'a>,
}

/// The next property of a list, or `None` at its `None` terminator.
fn property<'a>(r: &mut Reader<'a>) -> Result<Option<Property<'a>>> {
    let name = r.string()?;
    if name == "None" {
        return Ok(None);
    }
    let kind = r.string()?;
    let size = r.count()?;
    r.i32()?; // array index
    let (mut inner, mut value_type, mut flag) = (String::new(), String::new(), false);
    match kind.as_str() {
        "StructProperty" => {
            inner = r.string()?;
            r.take(16)?; // struct GUID
        }
        "BoolProperty" => flag = r.u8()? != 0,
        "ByteProperty" | "EnumProperty" | "ArrayProperty" | "SetProperty" => inner = r.string()?,
        "MapProperty" => {
            inner = r.string()?;
            value_type = r.string()?;
        }
        _ => {}
    }
    if r.u8()? != 0 {
        r.take(16)?; // property GUID
    }
    let value = Reader(r.take(size).with_context(|| format!("property {name}"))?);
    Ok(Some(Property { name, kind, inner, value_type, flag, value }))
}

fn properties<'a>(r: &mut Reader<'a>, mut f: impl FnMut(&Property<'a>) -> Result<()>) -> Result<()> {
    while let Some(p) = property(r)? {
        f(&p).with_context(|| format!("in {}", p.name))?;
    }
    Ok(())
}

/// A map with name-like keys. `f` reads each value (it must consume exactly that value).
fn map(p: &Property, mut f: impl FnMut(&str, &str, &mut Reader) -> Result<()>) -> Result<()> {
    ensure!(p.kind == "MapProperty", "{} is a {}", p.name, p.kind);
    // An enum key is stored as its name, even when typed `ByteProperty`.
    ensure!(
        matches!(p.inner.as_str(), "StrProperty" | "NameProperty" | "EnumProperty" | "ByteProperty"),
        "{} has {} keys",
        p.name,
        p.inner
    );
    let mut r = p.value.clone();
    if r.count()? != 0 {
        bail!("{} has removed keys", p.name);
    }
    for _ in 0..r.count()? {
        let key = r.string()?;
        f(&key, &p.value_type, &mut r)?;
    }
    Ok(())
}

/// An array of structs written as property lists: one inner tag, then the elements.
fn structs(p: &Property, mut f: impl FnMut(&mut Reader) -> Result<()>) -> Result<()> {
    ensure!(p.kind == "ArrayProperty" && p.inner == "StructProperty", "{} is not an array of structs", p.name);
    let mut r = p.value.clone();
    let n = r.count()?;
    let mut elements = property(&mut r)?.context("array without an element tag")?.value;
    for _ in 0..n {
        f(&mut elements)?;
    }
    Ok(())
}

/// A set or array of names.
fn names(p: &Property) -> Result<Vec<String>> {
    ensure!(matches!(p.inner.as_str(), "NameProperty" | "StrProperty"), "{} holds {}", p.name, p.inner);
    let mut r = p.value.clone();
    match p.kind.as_str() {
        "SetProperty" => ensure!(r.count()? == 0, "{} has removed elements", p.name),
        "ArrayProperty" => {}
        other => bail!("{} is a {other}", p.name),
    }
    (0..r.count()?).map(|_| r.string()).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // A writer for synthetic saves, in the UE 4.26 tagged-property layout. No game data.

    pub fn string(s: &str) -> Vec<u8> {
        let mut out = (s.len() as i32 + 1).to_le_bytes().to_vec();
        out.extend(s.as_bytes());
        out.push(0);
        out
    }

    fn int(n: usize) -> Vec<u8> {
        (n as i32).to_le_bytes().to_vec()
    }

    fn tag(name: &str, kind: &str, extra: Vec<u8>, value: Vec<u8>) -> Vec<u8> {
        [string(name), string(kind), int(value.len()), int(0), extra, vec![0], value].concat()
    }

    fn list(props: Vec<Vec<u8>>) -> Vec<u8> {
        [props.concat(), string("None")].concat()
    }

    fn str_prop(name: &str, v: &str) -> Vec<u8> {
        tag(name, "NameProperty", vec![], string(v))
    }

    fn bool_prop(name: &str, v: bool) -> Vec<u8> {
        [string(name), string("BoolProperty"), int(0), int(0), vec![v as u8, 0]].concat()
    }

    fn struct_prop(name: &str, kind: &str, value: Vec<u8>) -> Vec<u8> {
        tag(name, "StructProperty", [string(kind), vec![0; 16]].concat(), value)
    }

    fn struct_array(name: &str, elements: Vec<Vec<u8>>) -> Vec<u8> {
        let count = int(elements.len());
        let inner = struct_prop(name, "Element", elements.concat());
        tag(name, "ArrayProperty", string("StructProperty"), [count, inner].concat())
    }

    fn map_prop(name: &str, value_type: &str, entries: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
        let mut value = [int(0), int(entries.len())].concat();
        for (k, v) in entries {
            value.extend(string(k));
            value.extend(v);
        }
        tag(name, "MapProperty", [string("StrProperty"), string(value_type)].concat(), value)
    }

    /// (alias, tag, interacted, location)
    pub type Env<'a> = (&'a str, &'a str, bool, [f32; 3]);

    pub fn synthetic(camp: &str, envs: &[Env], pickups: &[(&str, bool)], items: &[&str]) -> Vec<u8> {
        let envs = envs.iter().map(|(alias, state, interacted, at)| {
            list(vec![
                str_prop("EnvStateSlotTag", state),
                str_prop("EnvAlias", alias),
                // Something to skip by size.
                tag("CurrentTriggerCount", "IntProperty", vec![], int(7)),
                struct_prop("ActorLocation", "Vector", at.iter().flat_map(|v| v.to_le_bytes()).collect()),
                struct_prop("InteractData", "SBInteractData", list(vec![bool_prop("bInteracted", *interacted)])),
            ])
        });
        let pickups = pickups
            .iter()
            .map(|(alias, got)| list(vec![str_prop("EventSpawnAlias", alias), bool_prop("bGetStorage", *got)]));
        let zone = list(vec![
            str_prop("ZoneAlias", "Zone_Test"),
            struct_array("ZoneEnvStorageList", envs.collect()),
            struct_array("ZoneEventItemStorageList", pickups.collect()),
        ]);
        let mut obtained = [int(0), int(items.len())].concat();
        items.iter().for_each(|i| obtained.extend(string(i)));

        let header = [
            b"EVAS\0\0\0\0GVAS".to_vec(),
            int(2),
            int(522),
            vec![4, 0, 26, 0, 2, 0, 0, 0, 0, 0],
            string("++Test"),
            int(3),
            int(1),
            vec![0; 20],
            string("/Script/Test.Save"),
        ];
        let body = list(vec![
            // An unknown property before the wanted ones.
            struct_prop("DataMap_SBActor", "Actors", vec![0xab; 33]),
            map_prop("DataMap_FString", "StrProperty", vec![("MapName", string("E03_Test_P")), ("CampAlias", string(camp))]),
            map_prop("DataMap_int32", "IntProperty", vec![("PlayTime", int(321))]),
            map_prop(
                "DataMap_SBEnv",
                "StructProperty",
                vec![("Env", list(vec![struct_array("ZoneContainerList", vec![zone])]))],
            ),
            map_prop(
                "DataMap_SBItem",
                "StructProperty",
                vec![("Item", list(vec![tag("ItemOtaineSet", "SetProperty", string("NameProperty"), obtained)]))],
            ),
        ]);
        [header.concat(), body, vec![0; 8]].concat()
    }

    /// Rules in the pack builder's format.
    const RULES: &str = r#"
# env:<alias> markers: spawn alias = type
[env]
"box_open" = "Env_SupplyBox_Normal01"
"box_auto" = "Env_SupplyBox_Recipe01_Down"
"box_locked" = "Env_SupplyBox_Display02_Passcode"
"box_missing" = "Env_SupplyBox_Normal02"
"record" = "Env_RecordsObject"
"record_puzzle" = "Env_RecordsObject"
"corpse" = "Env_Corpse_SP"
"core" = "Env_AngelRemains_BetaCore"

[camp]
"chair_used" = { camp = "Camp_01", type = "Env_Camp_Chair" }
"chair_new" = { camp = "Camp_02", type = "Env_Camp_Chair" }
"machine_new" = { camp = "Camp_02", type = "Env_Camp_TeleportMachine" }
"machine_used" = { camp = "Camp_03", type = "Env_Camp_TeleportMachine" }
"machine_notfirst" = { camp = "Camp_04", type = "Env_Camp_TeleportMachine" }
"#;

    #[test]
    fn done_rules() {
        let at = [0.0; 3];
        let bytes = synthetic(
            "chair_used",
            &[
                ("box_open", "Open", false, at),
                ("box_auto", "OpenAuto", true, at),
                ("box_locked", "WaitPuzzle", true, at),
                ("record", "On", true, at),
                ("record_puzzle", "CallPuzzle", true, at),
                ("corpse", "On", false, at),
                ("core", "Off", true, at),
                ("not_in_rules", "Open", true, at),
                ("chair_used", "NotFirst", false, [-16000.0, -28000.4, 2100.0]),
                ("chair_new", "First", false, at),
                ("machine_new", "On", false, at),
                ("machine_used", "Off", true, at),
                ("machine_notfirst", "NotFirst", false, at),
            ],
            &[("item_got", true), ("item_left", false)],
            &["Can_007", "Can_007_Skin", "Potion", "Item_Can_001"],
        );
        let save = parse(&bytes).unwrap();
        assert_eq!((save.map_name.as_deref(), save.play_seconds), (Some("E03_Test_P"), Some(321)));
        assert_eq!(save.camp_coords(), Some([-280.0, 21.0, -160.0]));
        let rules: SaveRules = toml::from_str(RULES).unwrap();
        assert_eq!(
            save.flags(&rules),
            [
                "camp:Camp_01",
                "camp:Camp_03",
                "can:Can_007",
                "env:box_auto",
                "env:box_open",
                "env:corpse",
                "env:record",
                "item:item_got",
            ]
        );
        // Without a pack, what needs no rules still works.
        assert_eq!(save.flags(&SaveRules::default()), ["can:Can_007", "item:item_got"]);
    }

    #[test]
    fn cut_off_or_foreign_files_are_errors() {
        let bytes = synthetic("a", &[("a", "On", true, [1.0; 3])], &[("b", true)], &["Can_001"]);
        // Everything but the 8 bytes after the list is needed.
        for n in 0..bytes.len() - 8 {
            assert!(parse(&bytes[..n]).is_err(), "cut at {n}");
        }
        assert!(parse(b"GVAS but not wrapped").is_err());
    }

    /// Local check on a real save: prints done/seen per type.
    /// `GAMEATLAS_SB_SAVE=<a copy of StellarBladeSaveNN.sav> GAMEATLAS_SB_RULES=<pack folder>
    /// cargo test -p gameatlas-core real_save -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_save() {
        let path = std::env::var("GAMEATLAS_SB_SAVE").expect("GAMEATLAS_SB_SAVE");
        let pack = std::env::var("GAMEATLAS_SB_RULES").expect("GAMEATLAS_SB_RULES");
        let started = std::time::Instant::now();
        let save = read_save(Path::new(&path)).unwrap();
        let rules = SaveRules::load(Path::new(&pack)).unwrap().expect("save_rules.toml");
        let flags: BTreeSet<String> = save.flags(&rules).into_iter().collect();
        println!("read in {:?}", started.elapsed());
        println!("map {:?}, camp {:?} at {:?}", save.map_name, save.camp_alias, save.camp_coords());
        println!("{} objects, {} pickups got, {} items", save.envs.len(), save.picked.len(), save.obtained.len());
        let mut by_type: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for (alias, kind) in &rules.env {
            if save.envs.contains_key(alias) {
                let n = by_type.entry(kind).or_default();
                n.0 += usize::from(flags.contains(&format!("env:{alias}")));
                n.1 += 1;
            }
        }
        for (kind, (done, seen)) in by_type {
            println!("{kind}: {done}/{seen}");
        }
        let seen: BTreeSet<&str> =
            rules.camp.iter().filter(|(a, _)| save.envs.contains_key(*a)).map(|(_, m)| m.camp.as_str()).collect();
        println!("camps: {}/{}", flags.iter().filter(|f| f.starts_with("camp:")).count(), seen.len());
        println!("cans: {}", flags.iter().filter(|f| f.starts_with("can:")).count());
        assert!(!save.envs.is_empty());
    }
}
