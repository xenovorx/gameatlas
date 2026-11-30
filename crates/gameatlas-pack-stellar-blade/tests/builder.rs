//! The pack builder's rules and the `.pak` / `.locres` readers, on synthetic data.

use gameatlas_pack_stellar_blade::build::{SaveRules, env_category, item_icon, map_bounds, pack_coords, persistent_levels, world_of};
use gameatlas_pack_stellar_blade::levels::{Aliases, Transform, Volume};
use gameatlas_pack_stellar_blade::{locres, pak::Pak};
use std::collections::HashSet;

fn fstring(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as i32 + 1).to_le_bytes());
    out.extend(s.as_bytes());
    out.push(0);
}

fn locres_file(version: u8) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend(1u32.to_le_bytes()); // entries
    body.extend(1u32.to_le_bytes()); // namespaces
    body.extend(0u32.to_le_bytes());
    fstring(&mut body, "Items");
    body.extend(1u32.to_le_bytes());
    body.extend(0u32.to_le_bytes());
    fstring(&mut body, "Can_Name");
    body.extend(0u32.to_le_bytes()); // source hash
    body.extend(0u32.to_le_bytes()); // text index
    if version == 4 {
        body.extend(77u32.to_le_bytes());
    }
    let mut out = vec![0x0E, 0x14, 0x74, 0x75, 0x67, 0x4A, 0x03, 0xFC, 0x4A, 0x15, 0x90, 0x9D, 0xC3, 0x37, 0x7F, 0x1B, version];
    out.extend((25 + body.len() as u64).to_le_bytes());
    out.extend(body);
    out.extend(1i32.to_le_bytes());
    fstring(&mut out, "A can");
    out.extend(1i32.to_le_bytes());
    out
}

#[test]
fn locres_versions() {
    for version in [3, 4] {
        assert_eq!(locres::parse(&locres_file(version)).unwrap()["Can_Name"], "A can");
    }
    assert!(locres::parse(&locres_file(9)).is_err());
    assert!(locres::parse(&locres_file(3)[..40]).is_err());
}

#[test]
fn pak_with_one_stored_file() {
    let content = b"hello";
    // The entry's own header (offset, sizes, method, hash, flags, block size), then its data.
    let mut file = Vec::new();
    for n in [0u64, content.len() as u64, content.len() as u64] {
        file.extend(n.to_le_bytes());
    }
    file.extend([0u8; 4 + 20 + 5]);
    file.extend(content);

    let mut dirs = Vec::new();
    dirs.extend(1i32.to_le_bytes());
    fstring(&mut dirs, "SB/Content/");
    dirs.extend(1i32.to_le_bytes());
    fstring(&mut dirs, "a.txt");
    dirs.extend(0i32.to_le_bytes()); // offset of its encoded entry

    let dir_offset = file.len() as u64;
    file.extend(&dirs);
    let mut index = Vec::new();
    fstring(&mut index, "../../../");
    index.extend(1u32.to_le_bytes());
    index.extend(0u64.to_le_bytes());
    index.extend(0u32.to_le_bytes()); // no path hash index
    index.extend(1u32.to_le_bytes());
    index.extend(dir_offset.to_le_bytes());
    index.extend((dirs.len() as u64).to_le_bytes());
    index.extend([0u8; 20]);
    index.extend(8i32.to_le_bytes());
    index.extend((1u32 << 31).to_le_bytes()); // flags: 32-bit offset
    index.extend(0u32.to_le_bytes());

    let index_offset = file.len() as u64;
    file.extend(&index);
    file.extend([0u8; 17]);
    file.extend(0x5A6F_12E1u32.to_le_bytes());
    file.extend(11u32.to_le_bytes());
    file.extend(index_offset.to_le_bytes());
    file.extend((index.len() as u64).to_le_bytes());
    file.extend([0u8; 20 + 160]);

    let path = std::env::temp_dir().join(format!("gameatlas-sb-{}.pak", std::process::id()));
    std::fs::write(&path, file).unwrap();
    let pak = Pak::open(&path).unwrap();
    assert!(pak.contains("SB/Content/a.txt"));
    assert_eq!(pak.read("SB/Content/a.txt").unwrap(), content);
    assert!(pak.read("nothing").is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn level_files_belong_to_worlds() {
    let paths: Vec<String> = [
        "Art/BG/WorldMap/Level_P/E04.umap",
        "Art/BG/WorldMap/Dungeon_P/AbyssLab_P.umap",
        "Art/BG/WorldMap/E03_WasteLand_P/E03_WasteLand_P.umap",
        "Art/BG/WorldMap/SubLevel/E04/E04_LD.umap",
        "GameDesign/Level/Test_P.umap",
    ]
    .map(String::from)
    .to_vec();
    let worlds = persistent_levels(&paths);
    assert_eq!(worlds.len(), 3);
    let of = |p| world_of(p, &worlds);
    assert_eq!(of("Art/BG/WorldMap/SubLevel/E04/E04_LD.umap"), Some("E04"));
    assert_eq!(of("Art/BG/WorldMap/SubLevel/AbyssLab/A_LD.umap"), Some("AbyssLab_P"));
    assert_eq!(of("Art/BG/WorldMap/E03_WasteLand_P/Sub/x.umap"), Some("E03_WasteLand_P"));
    assert_eq!(of("GameDesign/Level/Test_P.umap"), None);
}

#[test]
fn categories_coordinates_and_bounds() {
    assert_eq!(env_category("Env_SupplyBox_Normal01").map(|c| c.0), Some("supply"));
    assert_eq!(env_category("Env_SupplyBox_Display02_Passcode").map(|c| c.0), Some("passcode"));
    assert_eq!(env_category("Env_Camp_WLA_VendingMachine_Simple").map(|c| c.0), Some("vending"));
    for none in ["Env_SupplyBox_Can01", "Env_Can", "Env_CanCollection", "Env_VendingMachine_Fake_Can", "Env_Door"] {
        assert_eq!(env_category(none), None, "{none}");
    }
    // Unreal [X, Y, Z] cm → [Y, Z, X] m.
    assert_eq!(pack_coords([100.0, 250.0, -30.0]), [2.5, -0.3, 1.0]);
    let volume = Volume { map_alias: "M".into(), level: String::new(), location: [1000.0, 5000.0, 0.0], scale: [10.0, 10.0, 1.0] };
    // 2048 px picture, 2048 px cube: half = scale * 100.
    assert_eq!(map_bounds(&volume, 2048.0), [[40.0, 0.0], [60.0, 20.0]]);
}

#[test]
fn attached_components_turn_with_their_parent() {
    let parent = Transform { location: [10.0, 0.0, 0.0], rotation: [0.0, 90.0, 0.0], scale: [2.0, 2.0, 2.0] };
    let p = parent.apply([1.0, 0.0, 0.0]);
    assert!((p[0] - 10.0).abs() < 1e-9 && (p[1] - 2.0).abs() < 1e-9 && p[2].abs() < 1e-9, "{p:?}");
}

#[test]
fn aliases_are_found_as_names() {
    let keys: HashSet<String> = ["WLA_10_EnvS_5", "WLA_10_EnvS_075"].map(String::from).into();
    let names: Vec<String> = ["None", "WLA_10_EnvS", "WLA_10_EnvS_075"].map(String::from).to_vec();
    let mut blob = vec![9u8; 3];
    for (index, number) in [(1u32, 6u32), (2, 0), (1, 99)] {
        blob.extend(index.to_le_bytes());
        blob.extend(number.to_le_bytes());
    }
    let hits = Aliases::new(&keys).find(&blob, &names);
    assert_eq!(hits.into_iter().collect::<Vec<_>>(), ["WLA_10_EnvS_075", "WLA_10_EnvS_5"]);
}

#[test]
fn save_rules_are_toml() {
    let mut rules = SaveRules::default();
    rules.env.insert("A_EnvS_1".into(), "Env_RecordsObject".into());
    rules.camp.insert("A_EnvS_2".into(), ("A_Camp_01".into(), "Env_Camp_Chair".into()));
    let toml = rules.to_toml();
    assert!(toml.contains("[env]\n\"A_EnvS_1\" = \"Env_RecordsObject\"\n"), "{toml}");
    assert!(toml.contains("\"A_EnvS_2\" = { camp = \"A_Camp_01\", type = \"Env_Camp_Chair\" }"), "{toml}");
}

#[test]
fn item_pictures_from_the_item_table() {
    assert_eq!(item_icon("/Game/Art/UI/Texture/Item/BodyCore.BodyCore"), Some("Item/BodyCore"));
    assert_eq!(item_icon("Texture2D'/Game/Art/UI/Texture/Album/Icons/Icon_Book.Icon_Book'"), Some("Album/Icons/Icon_Book"));
    assert_eq!(item_icon("/Game/Art/Item/BP_Thing.BP_Thing"), None);
}
