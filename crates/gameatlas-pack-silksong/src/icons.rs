//! The game's own pictures for the markers, written to `icons/<name>.png`: an item's own inventory picture
//! (`icon`, `inventorySprite`, `singleIcon`), the map's pin pictures for places and fleas, and a few named
//! inventory pictures for what has no item asset (mask shards, spool fragments) or names no picture (relics).
//! Only sprite *names* are written here; the pictures come from the player's files.

use crate::bundles::Bundles;
use anyhow::Result;
use gameatlas_unity::{Assets, Image, ObjRef, PPtr, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// The inventory's sprite atlas, inside the Addressables folder.
pub const INVENTORY_ATLAS: &str = "atlases_assets_assets/sprites/_atlases/inventory.spriteatlas.bundle";

/// Category → inventory sprite, used before any pin or item picture.
pub const CATEGORY: &[(&str, &str)] = &[
    ("mask_shard", "Hornet_Spool_Upgrade_Shop_Icon_Heart"),
    ("spool", "Hornet_Spool_Upgrade_Shop_Icon"),
    ("craftmetal", "Hornet_Tool_Metal"),
    ("shell_shard", "I_shell_shard_icon_large"),
    ("relic", "Hornet_icon_0000_R_psalm_cylinder"),
];

/// Place categories → the pin Shakra sells for them, when the map's own pin has no picture.
pub const PLACE: &[(&str, &str)] = &[
    ("bench", "pin_bench_shop_icon"),
    ("bellway", "pin_stag_station_shop_icon"),
    ("tube", "pin_tube_station_shop_icon"),
    ("shop", "pin_shop_shop_icon"),
];

/// Relic name start → sprite (relic assets name no picture of their own).
pub const RELICS: &[(&str, &str)] = &[
    ("Psalm Cylinder", "Hornet_icon_0000_R_psalm_cylinder"),
    ("Librarian Melody Cylinder", "Hornet_icon_0000_R_psalm_cylinder"),
    ("Seal Chit", "Hornet_icon_0000_R_seal_chit"),
    ("Bone Record", "Hornet_icon_0002_R_bone_record"),
    ("Weaver Record", "Hornet_icon_0002_R_weaver_record"),
    ("Ancient Egg", "Hornet_icon_0004_R_ancient_egg"),
];

/// Fields of an item asset that hold its picture, best first (tools with states keep it one level down).
const PICTURE_FIELDS: &[&str] = &["inventorySprite", "icon", "singleIcon"];

/// The pictures to write, by file name (without `.png`).
#[derive(Default)]
pub struct Pictures {
    pub images: BTreeMap<String, Image>,
}

pub fn path(file: &str) -> String {
    format!("icons/{file}.png")
}

fn file_name(sprite: &str) -> String {
    sprite.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// Resolve a reference, loading the bundle it points into when it isn't loaded yet.
fn ensure(b: &Bundles, a: &mut Assets, from: usize, p: PPtr) -> Option<ObjRef> {
    if p.is_null() {
        return None;
    }
    if let Some(o) = a.resolve(from, p) {
        return Some(o);
    }
    let ext = a.files[from].externals.get(usize::try_from(p.file_id).ok()?.checked_sub(1)?)?;
    let path = b.bundle_of(&ext.path)?.to_path_buf();
    b.load(a, &path).ok()?;
    a.resolve(from, p)
}

/// The first picture field (searched one level into objects and arrays too, for tools with states).
fn picture_ptr(v: &Value, depth: u8) -> Option<PPtr> {
    for f in PICTURE_FIELDS {
        if let Some(p) = v.get(f).and_then(Value::as_pptr).filter(|p| !p.is_null()) {
            return Some(p);
        }
    }
    if depth == 0 {
        return None;
    }
    let children: Vec<&Value> = match v {
        Value::Object(fields) => fields.iter().map(|(_, v)| v).collect(),
        Value::Array(items) => items.iter().collect(),
        _ => return None,
    };
    children.into_iter().find_map(|c| picture_ptr(c, depth - 1))
}

impl Pictures {
    /// Decode a sprite (loading what it needs) and keep it under its name; returns the file name.
    fn add(&mut self, b: &Bundles, a: &mut Assets, s: ObjRef, warnings: &mut Vec<String>) -> Option<String> {
        let name = file_name(&a.sprite(s).ok()?.name);
        if self.images.contains_key(&name) {
            return Some(name);
        }
        let img = match a.sprite_image(s) {
            Ok(img) => img,
            Err(_) => {
                // The atlas page lives in a bundle that isn't loaded yet.
                let _ = b.load_deps(a, s.file, |_| true);
                match a.sprite_image(s) {
                    Ok(img) => img,
                    Err(e) => {
                        warnings.push(format!("icon {name}: {e:#}"));
                        return None;
                    }
                }
            }
        };
        self.images.insert(name.clone(), trim(&img));
        Some(name)
    }

    /// An item asset's own picture.
    pub fn item(&mut self, b: &Bundles, a: &mut Assets, item: ObjRef, value: &Value, warnings: &mut Vec<String>) -> Option<String> {
        let p = picture_ptr(value, 3)?;
        let s = ensure(b, a, item.file, p)?;
        self.add(b, a, s, warnings)
    }

    /// A map pin's picture.
    pub fn sprite(&mut self, b: &Bundles, a: &mut Assets, s: ObjRef, warnings: &mut Vec<String>) -> Option<String> {
        self.add(b, a, s, warnings)
    }

    /// Named inventory sprites (from [`INVENTORY_ATLAS`], loaded into `a`), by sprite name → file name.
    pub fn named(&mut self, b: &Bundles, a: &mut Assets, names: &[&str], warnings: &mut Vec<String>) -> HashMap<String, String> {
        let want: std::collections::HashSet<&str> = names.iter().copied().collect();
        let mut out = HashMap::new();
        for (s, n) in a.sprites_named(|n| want.contains(n)) {
            if out.contains_key(&n) {
                continue;
            }
            if let Some(f) = self.add(b, a, s, warnings) {
                out.insert(n, f);
            }
        }
        for n in names.iter().filter(|n| !out.contains_key(**n)) {
            warnings.push(format!("icon {n}: not in the game files"));
        }
        out
    }

    pub fn write(&self, used: &std::collections::BTreeSet<String>, out: &Path) -> Result<usize> {
        let dir = out.join("icons");
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        let mut n = 0;
        for f in used {
            if let Some(img) = self.images.get(f) {
                crate::build::write_png(img, &dir.join(format!("{f}.png")))?;
                n += 1;
            }
        }
        Ok(n)
    }
}

/// Cut the transparent edges off a picture and centre it in a square.
pub fn trim(img: &Image) -> Image {
    let (mut x0, mut y0, mut x1, mut y1) = (img.width, img.height, 0, 0);
    for y in 0..img.height {
        for x in 0..img.width {
            if img.pixel(x, y)[3] > 8 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x0 >= x1 || y0 >= y1 {
        return img.clone();
    }
    let side = (x1 - x0).max(y1 - y0);
    let mut out = Image::new(side, side);
    out.blit(&img.crop(x0, y0, x1 - x0, y1 - y0), (side - (x1 - x0)) / 2, (side - (y1 - y0)) / 2);
    out
}

/// The relic sprite for a relic marker's name.
pub fn relic(name: &str) -> Option<&'static str> {
    RELICS.iter().find(|(k, _)| name.starts_with(k)).map(|(_, s)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_fields_one_level_down() {
        let p = |id| Value::Object(vec![("m_FileID".into(), Value::Int(1)), ("m_PathID".into(), Value::Int(id))]);
        let tool = Value::Object(vec![("fullState".into(), Value::Object(vec![("inventorySprite".into(), p(7))]))]);
        assert_eq!(picture_ptr(&tool, 3).map(|p| p.path_id), Some(7));
        let item = Value::Object(vec![("tinyIcon".into(), p(3)), ("icon".into(), p(5))]);
        assert_eq!(picture_ptr(&item, 3).map(|p| p.path_id), Some(5));
        assert_eq!(picture_ptr(&Value::Object(vec![]), 3), None);
    }

    #[test]
    fn relics_by_name() {
        assert_eq!(relic("Psalm Cylinder Hang"), Some("Hornet_icon_0000_R_psalm_cylinder"));
        assert_eq!(relic("Seal Chit Ward Corpse"), Some("Hornet_icon_0000_R_seal_chit"));
        assert_eq!(relic("Weaver Totem Witch"), None);
    }

    #[test]
    fn trim_squares() {
        let mut img = Image::new(8, 8);
        let mut bar = Image::new(4, 2);
        bar.rgba.iter_mut().for_each(|b| *b = 255);
        img.blit(&bar, 2, 5);
        let t = trim(&img);
        assert_eq!((t.width, t.height), (4, 4));
    }
}
