//! Build the pack from a real Silksong install and check it against what is known about the game. Ignored by default
//! (no game files are in the repository). Run with
//!
//! ```sh
//! GAMEATLAS_SS_GAME=<game folder or its _Data folder> [GAMEATLAS_SS_SAVE=<userN.dat>] \
//!   cargo test --release -p gameatlas-pack-silksong --test real_game -- --ignored --nocapture
//! ```
//!
//! Checked on 1.0.29315 (Unity 6000.0.50f1, native Linux) with an early save (slot 2: one Rosary Set picked up in
//! Bone_10, resting at the Bone_10 bench).

use gameatlas_core::team_cherry::Rooms;
use gameatlas_core::{TeamCherryRules, load_pack, team_cherry_save};
use gameatlas_pack_silksong::build::{Options, build};
use std::path::PathBuf;

#[test]
#[ignore]
fn builds_from_the_real_game() {
    let game = PathBuf::from(std::env::var_os("GAMEATLAS_SS_GAME").expect("set GAMEATLAS_SS_GAME"));
    let out = tempfile::tempdir().unwrap();
    let s = build(&Options { game, out: out.path().to_path_buf(), px: 100.0 }).unwrap();
    eprintln!("{:?}", s.by_category);
    assert_eq!(s.scenes, 590);
    assert!(s.unplaced.is_empty(), "{:?}", s.unplaced);
    // Every flea on the map's flea tracker (27 `SavedFlea_<Scene>` plus two other flea bools), every spool fragment
    // and memory locket lying in a scene.
    let c = |k: &str| s.by_category.get(k).copied().unwrap_or(0);
    assert_eq!((c("flea"), c("spool"), c("memory_locket")), (29, 13, 18));
    assert!(c("mask_shard") >= 14 && c("tool") >= 25 && c("relic") >= 15 && c("bench") >= 60, "{:?}", s.by_category);

    let pack = load_pack(out.path()).unwrap();
    let m = |id: &str| pack.bundle.markers.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("no marker {id}"));
    let shard = m("Bone_East_20/Group/Heart Piece");
    assert_eq!((shard.category.as_str(), shard.flag.as_deref()), ("mask_shard", Some("pbi:Bone_East_20:Heart Piece")));
    assert_eq!(m("Slab_20/Slab Map Inspect").flag.as_deref(), Some("pd:HasSlabMap"));
    assert_eq!(m("Coral_39/Coral Warrior Item Spitter/Pit Pickup").flag.as_deref(), Some("pd:CollectedMementoGrey"));
    assert_eq!(m("Hang_03_top/Silk Spool").name, "Spool Fragment");

    // The collector's projection of the shard's scene position lands on the marker.
    let rooms = Rooms::load(out.path()).unwrap().unwrap();
    let p = rooms.project("Bone_East_20", [95.13, 12.18], None).unwrap();
    assert!((p[0] - shard.coords[0]).abs() < 0.01 && (p[1] - shard.coords[2]).abs() < 0.01, "{p:?} vs {:?}", shard.coords);
    assert!(rooms.spot("Bone_10", "RestBench").is_some());
    // Variants of a scene use their base scene's room.
    assert!(rooms.project("Aqueduct_05_festival", [100.0, 20.0], None).is_some());

    let rules = TeamCherryRules::load(out.path()).unwrap().unwrap();
    if let Some(save) = std::env::var_os("GAMEATLAS_SS_SAVE") {
        let save = team_cherry_save::read(std::path::Path::new(&save)).unwrap();
        // The flea pins are exactly the save's SavedFlea_<Scene> bools.
        let mut in_save: Vec<&str> =
            save["playerData"].as_object().unwrap().keys().map(String::as_str).filter(|k| k.starts_with("SavedFlea_")).collect();
        let mut pins: Vec<&str> = rules.player_bools.iter().map(String::as_str).filter(|k| k.starts_with("SavedFlea_")).collect();
        in_save.sort_unstable();
        pins.sort_unstable();
        assert_eq!(in_save.len(), 27);
        assert_eq!(pins, in_save);
        // Every player bool the rules read exists in the save.
        let pd = save["playerData"].as_object().unwrap();
        let missing: Vec<_> = rules.player_bools.iter().filter(|b| !pd.contains_key(*b)).collect();
        assert!(missing.is_empty(), "not in the save: {missing:?}");
        let flags: std::collections::HashSet<String> = rules.flags(&save).into_iter().collect();
        let ticked: Vec<&str> =
            pack.bundle.markers.iter().filter(|m| m.flag.as_ref().is_some_and(|f| flags.contains(f))).map(|m| m.id.as_str()).collect();
        eprintln!("{} done flags, ticked: {ticked:?}, respawn {:?}", flags.len(), rules.respawn(&save));
        if let Some((scene, marker)) = rules.respawn(&save) {
            assert!(rooms.spot(&scene, &marker).is_some(), "no spot for {scene}/{marker}");
        }
    }
}
