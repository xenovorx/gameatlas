//! Build the pack from a real Hollow Knight install and check it against what is known about the game. Ignored by
//! default (no game files are in the repository). Run with
//!
//! ```sh
//! GAMEATLAS_HK_DATA=<hollow_knight_Data> [GAMEATLAS_HK_SAVE=<userN.dat>] \
//!   cargo test --release -p gameatlas-pack-hollow-knight --test real_game -- --ignored --nocapture
//! ```
//!
//! Checked on 1.5.12620 (Unity 6000.0.61f1).

use gameatlas_core::team_cherry::Rooms;
use gameatlas_core::{TeamCherryRules, load_pack, team_cherry_save};
use gameatlas_pack_hollow_knight::build::{Options, build};
use std::path::PathBuf;

#[test]
#[ignore]
fn builds_from_the_real_game() {
    let data = PathBuf::from(std::env::var_os("GAMEATLAS_HK_DATA").expect("set GAMEATLAS_HK_DATA"));
    let out = tempfile::tempdir().unwrap();
    let s = build(&Options { data, out: out.path().to_path_buf(), px: 100.0, geo_rocks: false }).unwrap();
    eprintln!("{:?}", s.by_category);
    // Every grub, Whispering Root and lifeblood cocoon in the game is a scene object.
    assert_eq!((s.by_category["grub"], s.by_category["root"], s.by_category["cocoon"]), (46, 15, 8));
    assert!(s.by_category["charm"] >= 20 && s.by_category["bench"] >= 30, "{:?}", s.by_category);
    assert!(s.unplaced.is_empty(), "{:?}", s.unplaced);
    assert!(s.picture[0] < 6000 && s.picture[1] < 4000, "{:?}", s.picture);

    let pack = load_pack(out.path()).unwrap();
    let m = |id: &str| pack.bundle.markers.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("no marker {id}"));
    let seal = m("Crossroads_01/Shiny Item");
    assert_eq!((seal.name.as_str(), seal.flag.as_deref()), ("Hallownest Seal", Some("pbi:Crossroads_01:Shiny Item")));
    assert_eq!(m("Crossroads_22/Shiny Item").name, "Glowing Womb");
    assert_eq!(m("Fungus1_04/Cloak Corpse/Shiny Item").name, "Mothwing Cloak");

    // The collector's projection of the Seal's scene position lands on the marker.
    let rooms = Rooms::load(out.path()).unwrap().unwrap();
    let p = rooms.project("Crossroads_01", [40.60, 30.19], None).unwrap();
    assert!((p[0] - seal.coords[0]).abs() < 0.01 && (p[1] - seal.coords[2]).abs() < 0.01, "{p:?} vs {:?}", seal.coords);
    assert!(rooms.spot("Town", "RestBench").is_some());

    let rules = TeamCherryRules::load(out.path()).unwrap().unwrap();
    let Some(save) = std::env::var_os("GAMEATLAS_HK_SAVE") else { return };
    let save = team_cherry_save::read(&PathBuf::from(save)).unwrap();
    let flags: std::collections::HashSet<String> = rules.flags(&save).into_iter().collect();
    let grubs = pack.bundle.markers.iter().filter(|m| m.category == "grub" && m.flag.as_ref().is_some_and(|f| flags.contains(f))).count();
    assert_eq!(grubs as i64, rules.counters(&save)["grubs"], "grub markers ticked vs the save's grubsCollected");
}
