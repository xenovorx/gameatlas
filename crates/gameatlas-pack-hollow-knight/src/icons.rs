//! The game's own pictures for the markers, written to `icons/<sprite>.png`: map pins for places (and grubs,
//! roots, cocoons, which have pins too), inventory pictures for items, and each charm's picture from the
//! inventory's `CharmIconList`. Only the sprite *names* are written here; the pictures come from the player's files.

use crate::items::CHARMS;
use anyhow::Result;
use gameatlas_unity::reader::Reader;
use gameatlas_unity::{Assets, Image, ObjRef, PPtr, class};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Category → sprite.
pub const CATEGORY: &[(&str, &str)] = &[
    ("grub", "pin_grub_location"),
    ("mask_shard", "Heart_Piece_01"),
    ("vessel_fragment", "Inventory_soul_vessel_level_01"),
    ("charm", "charm_sprite_01"),
    ("notch", "Charm_Notch"),
    ("pale_ore", "inv_item__0009_ore"),
    ("relic", "inv_item__0013_wanderers-journal"),
    ("rancid_egg", "inv_rancid_egg"),
    ("key", "inv_item__0002_storeroom_key"),
    ("ability", "Inv_0015_dash-cloak"),
    ("chest", "InventoryCoin"),
    ("root", "pin_dream_tree"),
    ("cocoon", "pin_blue_health"),
    ("bench", "pin_bench"),
    ("stag", "pin_stag_station"),
    ("tram", "pin_tram_location"),
    ("spring", "pin_spa"),
];

/// Marker name → sprite, over its category's.
pub const NAMED: &[(&str, &str)] = &[
    ("Wanderer's Journal", "inv_item__0013_wanderers-journal"),
    ("Hallownest Seal", "inv_item__0012_hallownest-seal"),
    ("King's Idol", "inv_item__0010_Kings_idol"),
    ("Arcane Egg", "inv_item__0011_arcane-egg"),
    ("Mothwing Cloak", "Inv_0015_dash-cloak"),
    ("Shade Cloak", "items__0004_shade_cloak"),
    ("Mantis Claw", "items__0003_mantis-claw"),
    ("Crystal Heart", "items__0000_crystal-heart"),
    ("Monarch Wings", "items__0002_emperor-wings"),
    ("Isma's Tear", "items__0001_acid-armour"),
    ("King's Brand", "inv_white_brand"),
    ("City Crest", "inv_item_city_key"),
    ("Love Key", "inv_Love_Key"),
    ("Shopkeeper's Key", "inv_item__0002_storeroom_key"),
    ("Tram Pass", "inv_item__0001_tram_pass"),
    // The key that opens the Royal Waterways (Unconfirmed that the game shows it for every Simple Key).
    ("Simple Key", "inv_Waterways_Key"),
    ("Kingsoul fragment", "charm_white_left"),
];

/// Pictures found in the game files, by sprite name, and each charm's (1-based charm number → sprite).
pub struct Icons {
    sprites: HashMap<String, ObjRef>,
    charms: Vec<Option<ObjRef>>,
}

/// What a marker shows: `icons/<file>.png`.
pub fn path(file: &str) -> String {
    format!("icons/{file}.png")
}

fn file_name(sprite: &str) -> String {
    sprite.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

impl Icons {
    /// Find the pictures in `a` (`resources.assets`, the `sharedassets*.assets` and `globalgamemanagers.assets`
    /// for the script names).
    pub fn find(a: &Assets, warnings: &mut Vec<String>) -> Self {
        let wanted: std::collections::HashSet<&str> = CATEGORY.iter().chain(NAMED).map(|(_, s)| *s).collect();
        let mut sprites = HashMap::new();
        for (s, name) in a.sprites_named(|n| wanted.contains(n)) {
            // The same sprite can be in several files: keep the first that has a picture.
            if !sprites.contains_key(&name) && a.sprite(s).is_ok_and(|i| i.texture.is_some()) {
                sprites.insert(name, s);
            }
        }
        for w in wanted.iter().filter(|w| !sprites.contains_key(**w)) {
            warnings.push(format!("icon {w}: not in the game files, the markers stay dots"));
        }
        let charms = charm_list(a).unwrap_or_else(|| {
            warnings.push("CharmIconList not found: every charm gets the same picture".into());
            Vec::new()
        });
        Icons { sprites, charms }
    }

    /// The sprite a category shows, if found.
    pub fn category(&self, id: &str) -> Option<String> {
        let (_, s) = CATEGORY.iter().find(|(c, _)| *c == id)?;
        self.sprites.contains_key(*s).then(|| file_name(s))
    }

    /// The sprite a marker shows over its category's, if any.
    pub fn marker(&self, a: &Assets, category: &str, name: &str) -> Option<String> {
        if category == "charm"
            && let Some(n) = CHARMS.iter().position(|c| *c == name)
            && let Some(Some(s)) = self.charms.get(n + 1)
        {
            return a.sprite(*s).ok().map(|i| format!("charm_{}_{}", n + 1, file_name(&i.name)));
        }
        let (_, s) = NAMED.iter().find(|(n, _)| *n == name)?;
        self.sprites.contains_key(*s).then(|| file_name(s))
    }

    /// Write the pictures `used` names (from [`Self::category`] / [`Self::marker`]) to `<out>/icons/`.
    pub fn write(&self, a: &Assets, used: &std::collections::BTreeSet<String>, out: &Path, warnings: &mut Vec<String>) -> Result<usize> {
        let dir = out.join("icons");
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        let mut by_file: BTreeMap<String, ObjRef> = self.sprites.iter().map(|(n, s)| (file_name(n), *s)).collect();
        for (n, s) in self.charms.iter().enumerate() {
            if let Some(s) = s
                && let Ok(i) = a.sprite(*s)
            {
                by_file.insert(format!("charm_{n}_{}", file_name(&i.name)), *s);
            }
        }
        let mut written = 0;
        for f in used {
            let Some(s) = by_file.get(f) else { continue };
            match a.sprite_image(*s) {
                Ok(img) => {
                    crate::build::write_png(&trim(&img), &dir.join(format!("{f}.png")))?;
                    written += 1;
                }
                Err(e) => warnings.push(format!("icon {f}: {e:#}")),
            }
        }
        Ok(written)
    }
}

/// `CharmIconList.spriteList` (index = charm number): Hollow Knight's build has no type trees, so the field is
/// read by hand: after the MonoBehaviour's own fields comes the array, a count and then `PPtr<Sprite>`s.
fn charm_list(a: &Assets) -> Option<Vec<Option<ObjRef>>> {
    for mb in a.objects_of(class::MONO_BEHAVIOUR) {
        if a.script_name(mb).as_deref() != Some("CharmIconList") {
            continue;
        }
        let f = &a.files[mb.file];
        let (_, raw) = f.read_prefix(f.object(mb.path_id)?).ok()?;
        let mut r = Reader::new(raw, f.big_endian);
        let n = usize::try_from(r.i32().ok()?).ok()?;
        if !(CHARMS.len() + 1..=CHARMS.len() + 20).contains(&n) {
            continue;
        }
        let mut list = Vec::with_capacity(n);
        for _ in 0..n {
            let file_id = r.i32().ok()?;
            let path_id = r.i64().ok()?;
            list.push(a.resolve(mb.file, PPtr { file_id, path_id }));
        }
        if list.iter().skip(1).take(CHARMS.len()).filter(|s| s.is_some()).count() >= CHARMS.len() - 4 {
            return Some(list);
        }
    }
    None
}

/// Cut the transparent edges off a picture (inventory pictures sit in wide empty frames).
fn trim(img: &Image) -> Image {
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
    // Square, so every icon keeps its shape in the square marker.
    let side = (x1 - x0).max(y1 - y0);
    let mut out = Image::new(side, side);
    out.blit(&img.crop(x0, y0, x1 - x0, y1 - y0), (side - (x1 - x0)) / 2, (side - (y1 - y0)) / 2);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_icon_is_a_marker_name_or_charm() {
        let names = ["Wanderer's Journal", "Hallownest Seal", "King's Idol", "Arcane Egg", "Simple Key", "Kingsoul fragment"];
        for n in names {
            assert!(NAMED.iter().any(|(k, _)| *k == n), "{n}");
        }
        assert_eq!(file_name("Heart_Piece_01"), "Heart_Piece_01");
        assert_eq!(file_name("a b/c"), "a_b_c");
    }

    #[test]
    fn trim_makes_a_square_around_the_picture() {
        let mut img = Image::new(10, 10);
        let mut dot = Image::new(2, 4);
        dot.rgba.iter_mut().for_each(|b| *b = 255);
        img.blit(&dot, 3, 2);
        let t = trim(&img);
        assert_eq!((t.width, t.height), (4, 4));
        assert_eq!(t.pixel(0, 0)[3], 0);
        assert_eq!(t.pixel(1, 0)[3], 255);
    }
}
