//! What a tracked scene object is: category, name and the progress flag that marks it done.
//!
//! Flags (the collector writes them from the save):
//! - `pbi:<scene>:<id>`: `sceneData.persistentBoolItems` with `activated` (shinies, grubs, chests, mask shards, …)
//! - `geo:<scene>:<id>`: `sceneData.geoRocks` with `hitsLeft` 0
//! - `pd:<name>`: a `playerData` bool that is true (for pickups without a `PersistentBoolItem`)
//!
//! The names below are plain item names, written here (not read from the game).

use crate::fsm::Variables;
use crate::level::Tracked;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub category: &'static str,
    pub name: String,
    pub flag: Option<String>,
    pub spoiler: bool,
    pub note: Option<String>,
}

/// Category id, name, colour (in display order).
/// Categories that are map pins (places), not collectibles.
pub const PLACES: &[&str] = &["bench", "stag", "tram", "spring"];

pub const CATEGORIES: &[(&str, &str, &str)] = &[
    ("grub", "Grubs", "#9be36a"),
    ("mask_shard", "Mask shards", "#f4f4f4"),
    ("vessel_fragment", "Vessel fragments", "#8fd3ff"),
    ("charm", "Charms", "#ffb347"),
    ("notch", "Charm notches", "#ff8fb1"),
    ("pale_ore", "Pale Ore", "#c9d6e3"),
    ("relic", "Relics", "#e0c36a"),
    ("rancid_egg", "Rancid Eggs", "#b5a36b"),
    ("key", "Keys and passes", "#d6a2ff"),
    ("ability", "Abilities", "#ffe066"),
    ("item", "Other items", "#cfcfcf"),
    ("chest", "Geo chests", "#f0a35e"),
    ("root", "Whispering Roots", "#f5f0c8"),
    ("cocoon", "Lifeblood cocoons", "#5fb6ff"),
    ("bench", "Benches", "#a7a7a7"),
    ("stag", "Stag stations", "#c08a5a"),
    ("tram", "Trams", "#7fb0b0"),
    ("spring", "Hot springs", "#6fd0d0"),
    ("geo_rock", "Geo rocks", "#8a8f99"),
];

pub const CHARMS: [&str; 40] = [
    "Gathering Swarm", "Wayward Compass", "Grubsong", "Stalwart Shell", "Baldur Shell", "Fury of the Fallen",
    "Quick Focus", "Lifeblood Heart", "Lifeblood Core", "Defender's Crest", "Flukenest", "Thorns of Agony",
    "Mark of Pride", "Steady Body", "Heavy Blow", "Sharp Shadow", "Spore Shroom", "Longnail", "Shaman Stone",
    "Soul Catcher", "Soul Eater", "Glowing Womb", "Fragile Heart", "Fragile Greed", "Fragile Strength",
    "Nailmaster's Glory", "Joni's Blessing", "Shape of Unn", "Hiveblood", "Dream Wielder", "Dashmaster",
    "Quick Slash", "Spell Twister", "Deep Focus", "Grubberfly's Elegy", "Kingsoul", "Sprintmaster", "Dreamshield",
    "Weaversong", "Grimmchild",
];

/// `playerData` bools that shinies set: category and name.
fn player_bool(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "hasDash" => ("ability", "Mothwing Cloak"),
        "hasShadowDash" => ("ability", "Shade Cloak"),
        "hasWalljump" => ("ability", "Mantis Claw"),
        "hasSuperDash" => ("ability", "Crystal Heart"),
        "hasDoubleJump" => ("ability", "Monarch Wings"),
        "hasAcidArmour" => ("ability", "Isma's Tear"),
        "hasDreamNail" => ("ability", "Dream Nail"),
        "hasKingsBrand" => ("key", "King's Brand"),
        "hasCityKey" => ("key", "City Crest"),
        "hasLoveKey" => ("key", "Love Key"),
        "hasSlykey" => ("key", "Shopkeeper's Key"),
        "hasTramPass" => ("key", "Tram Pass"),
        "gotLurkerKey" => ("key", "Simple Key"),
        "hasJournal" => ("item", "Hunter's Journal"),
        "hasGodfinder" => ("item", "Godtuner"),
        "gotQueenFragment" | "gotKingFragment" => ("charm", "Kingsoul fragment"),
        _ => return None,
    })
}

/// `Trinket Num` in the shiny's FSM: what it gives when no `PD Bool Name` says otherwise.
fn trinket(n: i32) -> Option<(&'static str, &'static str)> {
    Some(match n {
        1 => ("relic", "Wanderer's Journal"),
        2 => ("relic", "Hallownest Seal"),
        3 => ("relic", "King's Idol"),
        4 => ("relic", "Arcane Egg"),
        6 => ("key", "Tram Pass"),
        8 => ("key", "Shopkeeper's Key"),
        9 => ("key", "City Crest"),
        10 => ("key", "Love Key"),
        11 => ("rancid_egg", "Rancid Egg"),
        12 => ("key", "Simple Key"),
        13 => ("notch", "Charm Notch"),
        14 => ("pale_ore", "Pale Ore"),
        _ => return None,
    })
}

fn shiny(vars: &Variables) -> Option<(&'static str, String, Option<String>)> {
    let pd = vars.string("PD Bool Name").or_else(|| vars.string("playerData bool")).map(str::to_string);
    let charm = vars.int("Charm ID").filter(|&n| (1..=40).contains(&n));
    if let Some(n) = charm.filter(|_| vars.bool("Charm") || pd.as_deref().is_some_and(|p| p.starts_with("gotCharm_"))) {
        return Some(("charm", CHARMS[n as usize - 1].to_string(), pd));
    }
    if let Some((cat, name)) = pd.as_deref().and_then(player_bool) {
        return Some((cat, name.to_string(), pd));
    }
    if vars.bool("Dash Cloak") {
        return Some(("ability", "Shade Cloak".into(), pd));
    }
    if let Some((cat, name)) = vars.int("Trinket Num").and_then(trinket) {
        return Some((cat, name.to_string(), pd));
    }
    None
}

/// Classify a tracked object of `scene`; `None` for things that aren't collectibles (enemies, walls, levers…).
pub fn classify(scene: &str, t: &Tracked) -> Option<Item> {
    let pbi_flag = t.pbi.as_ref().map(|id| format!("pbi:{scene}:{id}"));
    let simple = |category: &'static str, name: &str| {
        Some(Item { category, name: name.to_string(), flag: pbi_flag.clone(), spoiler: false, note: None })
    };
    let n = t.name.as_str();
    if t.geo_rock {
        return Some(Item { category: "geo_rock", name: "Geo rock".into(), flag: Some(format!("geo:{scene}:{n}")), spoiler: false, note: None });
    }
    if n.starts_with("Grub Bottle") {
        return simple("grub", "Grub");
    }
    if n.starts_with("Heart Piece") && t.pbi.is_some() {
        return simple("mask_shard", "Mask Shard");
    }
    if n.starts_with("Vessel Fragment") {
        return simple("vessel_fragment", "Vessel Fragment");
    }
    if n == "Dream Plant" {
        return simple("root", "Whispering Root");
    }
    if n.starts_with("Health Cocoon") {
        return simple("cocoon", "Lifeblood Cocoon");
    }
    // Without a PersistentBoolItem only an object that looks like a pickup counts: many NPC, door and scene-state
    // FSMs only *check* a player bool (Quirrel and `hasWalljump`, the Abyss door and `hasKingsBrand`).
    let last = t.path.rsplit('/').next().unwrap_or(&t.path);
    let pickup_like = t.pbi.is_some() || last.contains("Shiny") || last.ends_with(" Get");
    if pickup_like
        && let Some(vars) = &t.vars
        && let Some((category, name, pd)) = shiny(vars)
    {
        // A pickup tracked by the scene is done when its object is; else by the player bool it sets.
        let flag = pbi_flag.clone().or_else(|| pd.clone().map(|p| format!("pd:{p}")));
        let spoiler = matches!(category, "charm" | "ability" | "key" | "notch" | "item");
        let note = (!t.path.ends_with("Shiny Item") && !t.path.contains("Shiny Item Stand")).then(|| t.path.clone());
        return Some(Item { category, name, flag, spoiler, note });
    }
    if n.contains("Chest") && t.pbi.is_some() && !t.path.contains("/Item") {
        return simple("chest", "Geo chest");
    }
    None
}

/// The player-facing name of a map area (`Game_Map`'s area objects are named in the code's own words).
pub fn area_name(area: &str) -> &str {
    match area {
        "Crossroads" => "Forgotten Crossroads",
        "Town_Tutorial" => "Dirtmouth",
        "Green_Path" => "Greenpath",
        "Fog_Canyon" => "Fog Canyon",
        "Queens_Gardens" => "Queen's Gardens",
        "Kingdoms_Edge" => "Kingdom's Edge",
        "Resting_Grounds" => "Resting Grounds",
        "Waterways" => "Royal Waterways",
        "Cliffs" => "Howling Cliffs",
        "" => "Hallownest",
        other => other,
    }
}

/// Map pin sprites → category and name.
pub fn pin(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "pin_bench" => ("bench", "Bench"),
        "pin_stag_station" => ("stag", "Stag station"),
        "pin_tram_location" => ("tram", "Tram"),
        "pin_spa" => ("spring", "Hot spring"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracked(name: &str, path: &str, pbi: bool, vars: Option<Variables>) -> Tracked {
        Tracked { name: name.into(), path: path.into(), pos: [0.0; 2], pbi: pbi.then(|| name.into()), geo_rock: false, vars }
    }

    fn vars(ints: &[(&str, i32)], bools: &[&str], strings: &[(&str, &str)]) -> Variables {
        Variables {
            ints: ints.iter().map(|(k, x)| (k.to_string(), *x)).collect(),
            bools: bools.iter().map(|k| (k.to_string(), true)).collect(),
            strings: strings.iter().map(|(k, x)| (k.to_string(), x.to_string())).collect(),
            ..Variables::default()
        }
    }

    #[test]
    fn shinies() {
        // Crossroads_22: Glowing Womb.
        let t = tracked("Shiny Item", "Shiny Item", true, Some(vars(&[("Charm ID", 22)], &["Charm"], &[("PD Bool Name", "gotCharm_22")])));
        let i = classify("Crossroads_22", &t).unwrap();
        assert_eq!((i.category, i.name.as_str(), i.flag.as_deref()), ("charm", "Glowing Womb", Some("pbi:Crossroads_22:Shiny Item")));
        // Crossroads_01: a Hallownest Seal (Trinket Num 2, no player bool).
        let t = tracked("Shiny Item", "Shiny Item", true, Some(vars(&[("Trinket Num", 2)], &["Show Charm Tute"], &[])));
        assert_eq!(classify("Crossroads_01", &t).unwrap().name, "Hallownest Seal");
        // Grubfather's reward has no PersistentBoolItem: the player bool marks it.
        let t = tracked("Shiny Item Grubberfly", "Loose Rewards/Shiny Item Grubberfly", false, Some(vars(&[("Charm ID", 35)], &["Charm"], &[("PD Bool Name", "gotCharm_35")])));
        let i = classify("Crossroads_38", &t).unwrap();
        assert_eq!((i.flag.as_deref(), i.note.as_deref()), (Some("pd:gotCharm_35"), Some("Loose Rewards/Shiny Item Grubberfly")));
        // A City Crest despite its trinket number.
        let t = tracked("Shiny Item", "Key Giver/Shiny Item", true, Some(vars(&[("Trinket Num", 9)], &[], &[("PD Bool Name", "hasCityKey")])));
        assert_eq!(classify("Crossroads_10", &t).unwrap().name, "City Crest");
        // Crystal Heart: no PersistentBoolItem, a "… Get" object.
        let t = tracked("Super Dash Get", "Super Dash Get", false, Some(vars(&[], &[], &[("PD Bool Name", "hasSuperDash")])));
        assert_eq!(classify("Mines_31", &t).unwrap().flag.as_deref(), Some("pd:hasSuperDash"));
        // An NPC or door FSM that only checks a player bool is not a pickup.
        for (name, path) in [("Quirrel Station NPC", "Quirrel Station NPC"), ("Inspect Region", "_Props/abyss_door/Inspect Region")] {
            let t = tracked(name, path, false, Some(vars(&[], &[], &[("PD Bool Name", "hasWalljump")])));
            assert!(classify("X", &t).is_none(), "{path}");
        }
        // An FSM with nothing to give is not a marker.
        assert!(classify("X", &tracked("Shiny", "Cornifer Card/Shiny", true, Some(vars(&[], &[], &[])))).is_none());
    }

    #[test]
    fn scene_objects() {
        assert_eq!(classify("Crossroads_35", &tracked("Grub Bottle", "Grub Bottle", true, None)).unwrap().flag.as_deref(), Some("pbi:Crossroads_35:Grub Bottle"));
        assert_eq!(classify("Room_Mansion", &tracked("Heart Piece Folder", "Heart Piece Folder", false, None)), None);
        assert_eq!(classify("Fungus1_13", &tracked("Chest", "Chest", true, None)).unwrap().category, "chest");
        assert_eq!(classify("X", &tracked("Dream Plant Orb (3)", "Dream Plant Orb (3)", true, None)), None);
        assert_eq!(classify("X", &tracked("Zombie Runner", "Zombie Runner", true, None)), None);
        let mut rock = tracked("Geo Rock 2", "_Props/Geo Rock 2", false, None);
        rock.geo_rock = true;
        assert_eq!(classify("Crossroads_01", &rock).unwrap().flag.as_deref(), Some("geo:Crossroads_01:Geo Rock 2"));
    }
}
