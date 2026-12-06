//! Categories, and what a pickup or map pin is. Names are the game's own asset names (`Straight Pin`,
//! `Memento Garmond`), tidied; the localised display names are not read.

use crate::bundles::Linked;
use gameatlas_unity::Value;

/// (id, name, colour)
/// Categories that are map pins (places), not collectibles.
pub const PLACES: &[&str] = &["bench", "bellway", "tube", "shop"];

pub const CATEGORIES: &[(&str, &str, &str)] = &[
    ("mask_shard", "Mask Shards", "#f2f2f8"),
    ("spool", "Spool Fragments", "#c9a0ff"),
    ("flea", "Fleas", "#ffb347"),
    ("memory_locket", "Memory Lockets", "#6fd3ff"),
    ("tool", "Tools", "#ff6b6b"),
    ("relic", "Relics", "#d4af37"),
    ("memento", "Mementos", "#b0e57c"),
    ("craftmetal", "Craftmetal", "#a8a8b8"),
    ("key", "Keys", "#f0d060"),
    ("map", "Maps", "#80c080"),
    ("quest", "Quest Items", "#e0a0c0"),
    ("shell_shard", "Shell Shards", "#9ad0d0"),
    ("rosary", "Rosaries", "#ffd27f"),
    ("item", "Other Items", "#c0c0c0"),
    ("bench", "Benches", "#7fdbff"),
    ("bellway", "Bellways", "#ffcc66"),
    ("tube", "Ventrica", "#66ccff"),
    ("shop", "Shops", "#ff99cc"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub category: &'static str,
    pub name: String,
    /// A save bool that ticks this pickup when it has no scene flag (`linkedPDBool`, `uniqueCollectBool`).
    pub pd_bool: Option<String>,
}

/// `Rosary_Set_Frayed` → `Rosary Set Frayed`.
pub fn tidy(name: &str) -> String {
    name.replace('_', " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// What a pickup's item asset is.
pub fn classify(it: &Linked) -> Item {
    let n = it.name.as_str();
    let script = it.script.as_deref().unwrap_or_default();
    let category = if n == "Crest Socket Unlocker" {
        "memory_locket"
    } else if script.starts_with("ToolItem") {
        "tool"
    } else if script == "CollectableRelic" {
        "relic"
    } else if script == "CollectableItemMemento" {
        "memento"
    } else if n == "Tool Metal" {
        "craftmetal"
    } else if n.starts_with("Rosary_Set") {
        "rosary"
    } else if n == "Shard Pouch" || n == "Great Shard" {
        "shell_shard"
    } else if script == "Quest" {
        "quest"
    } else if n.ends_with(" Map") || it.value.get("isMap").and_then(Value::as_i64) == Some(1) {
        "map"
    } else if n.contains("Key") {
        "key"
    } else if n == "Cog Heart Pieces" {
        "mask_shard"
    } else {
        "item"
    };
    let name = match (category, n) {
        ("memory_locket", _) => "Memory Locket".to_string(),
        ("craftmetal", _) => "Craftmetal".to_string(),
        ("shell_shard", "Shard Pouch") => "Shell Shard Pouch".to_string(),
        ("mask_shard", _) => "Mask Shard".to_string(),
        _ => tidy(n),
    };
    let pd_bool = str_field(&it.value, "linkedPDBool").or_else(|| str_field(&it.value, "uniqueCollectBool"));
    Item { category, name, pd_bool }
}

/// A `PersistentBoolItem` world item (`Heart Piece`, `Silk Spool`).
pub fn world_item(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "Heart Piece" => Some(("mask_shard", "Mask Shard")),
        "Silk Spool" => Some(("spool", "Spool Fragment")),
        _ => None,
    }
}

/// A map pin by its object name: (category, name, save bool for fleas).
pub fn pin(kind: &str, parent_is_flea_tracker: bool) -> Option<(&'static str, String, Option<String>)> {
    if parent_is_flea_tracker {
        // One pin per flea, named after the save bool that is set once it is rescued.
        return (!kind.contains(' ')).then(|| {
            let name = match kind.strip_prefix("SavedFlea_") {
                Some(scene) => format!("Flea ({})", scene.replace('_', " ")),
                None => tidy(kind),
            };
            ("flea", name, Some(kind.to_string()))
        });
    }
    let (category, name) = match kind {
        "Bench Pin" | "Bench Pin Toll" | "Bench Pin Pre" | "Bench Pin Caravan" | "Bench Pin Steel Soul" | "Bench Pin Swamp Shaman" => ("bench", "Bench"),
        "Bench Pin Bellshrine" => ("bench", "Bench (Bell Shrine)"),
        "Bellway Pin" => ("bellway", "Bellway"),
        "Tube Pin" => ("tube", "Ventrica station"),
        "Flea Caravan Pin" => ("shop", "Flea Caravan"),
        k if k.starts_with("Shop Pin") => ("shop", "Shop"),
        _ => return None,
    };
    Some((category, name.to_string(), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked(name: &str, script: &str, fields: Vec<(&str, Value)>) -> Linked {
        Linked { obj: gameatlas_unity::ObjRef { file: 0, path_id: 0 }, name: name.into(), script: Some(script.into()), value: Value::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect()) }
    }

    #[test]
    fn items_by_class_and_name() {
        assert_eq!(classify(&linked("Straight Pin", "ToolItemBasic", vec![])).category, "tool");
        assert_eq!(classify(&linked("Crest Socket Unlocker", "CollectableItemBasic", vec![])).name, "Memory Locket");
        assert_eq!(classify(&linked("Rosary_Set_Frayed", "CollectableItemBasic", vec![])).name, "Rosary Set Frayed");
        let map = classify(&linked("Slab Map", "PlayerDataCollectable", vec![("linkedPDBool", Value::String("HasSlabMap".into())), ("isMap", Value::UInt(1))]));
        assert_eq!((map.category, map.pd_bool.as_deref()), ("map", Some("HasSlabMap")));
        let m = classify(&linked("Grey Memento", "CollectableItemMemento", vec![("uniqueCollectBool", Value::String("CollectedMementoGrey".into()))]));
        assert_eq!((m.category, m.pd_bool.as_deref()), ("memento", Some("CollectedMementoGrey")));
        assert_eq!(classify(&linked("Slab Key A", "PlayerDataCollectable", vec![])).category, "key");
    }

    #[test]
    fn pins() {
        assert_eq!(pin("SavedFlea_Bone_06", true), Some(("flea", "Flea (Bone 06)".into(), Some("SavedFlea_Bone_06".into()))));
        assert_eq!(pin("Flea Tracker Markers", true), None);
        assert_eq!(pin("Bench Pin", false).unwrap().0, "bench");
        assert_eq!(pin("Shop Pin Grindle", false).unwrap().0, "shop");
        assert_eq!(pin("Map_Arrow", false), None);
    }
}
