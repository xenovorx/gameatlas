//! Checks against the real Hollow Knight (1.5.12620) and Silksong (1.0.29315) files. Ignored by default: no
//! game files are in the repository. Run with
//!
//! ```sh
//! GAMEATLAS_UNITY_DATA=<folder> GAMEATLAS_UNITY_REF=<folder> cargo test -p gameatlas-unity --test real_files -- --ignored
//! ```
//!
//! `GAMEATLAS_UNITY_DATA` holds copies of the player's own files: `hk/globalgamemanagers`, `hk/level37`,
//! `hk/resources.assets` (+ `hk/resources.assets.resS` for the picture test), `ss/maps_assets_all.bundle`,
//! `ss/bone_01c.bundle`. `GAMEATLAS_UNITY_REF` (optional) holds UnityPy's outputs to compare with
//! (`hk-scenes.json`, `hk-gamemap.json`, from the Phase 5b research scripts).

use gameatlas_unity::{Assets, ObjRef, class};
use std::path::PathBuf;

fn data(rel: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("GAMEATLAS_UNITY_DATA").expect("set GAMEATLAS_UNITY_DATA")).join(rel)
}

fn reference(name: &str) -> Option<serde_json::Value> {
    let dir = PathBuf::from(std::env::var_os("GAMEATLAS_UNITY_REF")?);
    Some(serde_json::from_slice(&std::fs::read(dir.join(name)).ok()?).unwrap())
}

fn find(a: &Assets, file: usize, name: &str) -> Vec<gameatlas_unity::SceneObject> {
    a.scene_objects(file).unwrap().into_iter().filter(|o| o.name == name).collect()
}

fn near(p: [f64; 3], x: f64, y: f64) -> bool {
    (p[0] - x).abs() < 0.01 && (p[1] - y).abs() < 0.01
}

#[test]
#[ignore]
fn hk_scene_list() {
    let mut a = Assets::new();
    let f = a.load(&data("hk/globalgamemanagers")).unwrap()[0];
    let bs = a.objects_of(class::BUILD_SETTINGS).next().unwrap();
    let v = a.read(bs).unwrap();
    let scenes: Vec<&str> = v.field("scenes").unwrap().as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
    assert_eq!(scenes.len(), 501);
    assert_eq!(scenes[37], "Assets/Scenes/Crossroads/Crossroads_01.unity");
    if let Some(r) = reference("hk-scenes.json") {
        let want: Vec<&str> = r.as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
        assert_eq!(scenes, want);
    }
    assert_eq!(a.files[f].unity_version, "6000.0.61f1");
}

#[test]
#[ignore]
fn hk_object_positions() {
    let mut a = Assets::new();
    let f = a.load(&data("hk/level37")).unwrap()[0];
    for (name, x, y) in [("Secret Mask", 28.03, 31.57), ("Shiny Item", 40.60, 30.19), ("Geo Rock 2", 46.83, 1.57)] {
        let hits = find(&a, f, name);
        assert!(hits.iter().any(|o| near(o.position(), x, y)), "{name}: {:?}", hits.iter().map(|o| o.position()).collect::<Vec<_>>());
    }
}

/// HK's map: `Game_Map` → areas → rooms, as the research script walked it (positions relative to Game_Map).
#[test]
#[ignore]
fn hk_game_map() {
    let mut a = Assets::new();
    let f = a.load(&data("hk/resources.assets")).unwrap()[0];
    let root = find(&a, f, "Game_Map").into_iter().find(|o| !o.path.contains('/')).expect("Game_Map");
    let mut out = Vec::new();
    /// Path, depth, local x/y, position under Game_Map, sprite (name, width, height, pixels per unit).
    type Entry = (String, usize, [f64; 2], [f64; 2], Option<(String, f64, f64, f64)>);
    fn walk(a: &Assets, go: ObjRef, depth: usize, parent: [f64; 2], path: &str, out: &mut Vec<Entry>) {
        let g = a.game_object(go).unwrap();
        let t = a.transform(a.transform_of(go).unwrap()).unwrap();
        let path = if path.is_empty() { g.name.clone() } else { format!("{path}/{}", g.name) };
        let local = [t.local_position[0], t.local_position[1]];
        let pos = [parent[0] + local[0], parent[1] + local[1]];
        let sprite = a.renderer_sprite(go).unwrap().map(|s| {
            let i = a.sprite(s).unwrap();
            (i.name, i.rect[2], i.rect[3], i.pixels_per_unit)
        });
        out.push((path.clone(), depth, local, pos, sprite));
        if depth < 2 {
            for c in &t.children {
                let ct = a.resolve(go.file, *c).unwrap();
                let cgo = a.resolve(go.file, a.transform(ct).unwrap().game_object).unwrap();
                walk(a, cgo, depth + 1, if depth == 1 { pos } else { [0.0, 0.0] }, &path, out);
            }
        }
    }
    walk(&a, root.game_object, 0, [0.0, 0.0], "", &mut out);
    assert_eq!(out.iter().filter(|e| e.1 == 1).count(), 20);
    let rooms = out.iter().filter(|e| e.1 == 2 && e.4.is_some()).count();
    assert!(rooms >= 386, "{rooms} rooms with a sprite");
    let Some(r) = reference("hk-gamemap.json") else { return };
    let want = r.as_array().unwrap();
    assert_eq!(out.len(), want.len());
    for (got, w) in out.iter().zip(want) {
        assert_eq!(got.0, w["path"].as_str().unwrap());
        let wl: Vec<f64> = w["local"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert!((got.2[0] - wl[0]).abs() < 0.001 && (got.2[1] - wl[1]).abs() < 0.001, "{}: local {:?} vs {wl:?}", got.0, got.2);
        let wp: Vec<f64> = w["pos"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert!((got.3[0] - wp[0]).abs() < 1e-4 && (got.3[1] - wp[1]).abs() < 1e-4, "{}: pos", got.0);
        match (&got.4, w["sprite"].as_array()) {
            (Some((name, sw, sh, ppu)), Some(ws)) => {
                assert_eq!(name, ws[0].as_str().unwrap(), "{}", got.0);
                assert_eq!([*sw, *sh, *ppu], [ws[1].as_f64().unwrap(), ws[2].as_f64().unwrap(), ws[3].as_f64().unwrap()], "{}", got.0);
            }
            (None, None) => {}
            (g, w) => panic!("{}: sprite {g:?} vs {w:?}", got.0),
        }
    }
}

/// One map sprite's picture (needs the part of `resources.assets.resS` its atlas page is in).
#[test]
#[ignore]
fn hk_map_sprite_picture() {
    let mut a = Assets::new();
    let f = a.load(&data("hk/resources.assets")).unwrap()[0];
    let room = find(&a, f, "Crossroads_01").into_iter().find(|o| o.path.starts_with("Game_Map/")).expect("room");
    let s = a.renderer_sprite(room.game_object).unwrap().unwrap();
    let info = a.sprite(s).unwrap();
    let t = info.texture.unwrap();
    let tex = a.texture_info(t).unwrap();
    let sd = a.read(t).unwrap();
    let sd = sd.field("m_StreamData").unwrap();
    eprintln!("{} in {} ({}x{}, format {}), rect {:?}, stream {} at {} size {}", info.name, tex.name, tex.width, tex.height, tex.format, info.texture_rect, sd.str_of("path").unwrap(), sd.i64_of("offset").unwrap(), sd.i64_of("size").unwrap());
    let img = a.sprite_image(s).unwrap();
    assert_eq!((img.width, img.height), (info.rect[2] as u32, info.rect[3] as u32));
    assert!(img.rgba.chunks(4).any(|p| p[3] > 0), "picture is fully transparent");
    if let Some(out) = std::env::var_os("GAMEATLAS_UNITY_DUMP") {
        std::fs::write(PathBuf::from(out).join("crossroads_01.rgba"), &img.rgba).unwrap();
    }
}

#[test]
#[ignore]
fn ss_map_bundle() {
    let mut a = Assets::new();
    let files = a.load(&data("ss/maps_assets_all.bundle")).unwrap();
    let f = files[0];
    let objs = a.scene_objects(f).unwrap();
    let root = objs.iter().find(|o| o.name == "Game_Map_Hornet" && !o.path.contains('/')).expect("Game_Map_Hornet");
    let areas = objs.iter().filter(|o| o.path.matches('/').count() == 1 && o.path.starts_with("Game_Map_Hornet/")).count();
    assert!(areas >= 33, "{areas} children under {}", root.path);
    // Rooms carry a GameMapScene MonoBehaviour, readable through the bundle's own type trees.
    let mbs: Vec<_> = a.files[f].objects_of(class::MONO_BEHAVIOUR).map(|o| a.files[f].read(o).unwrap()).filter(|v| v.get("initialState").is_some()).collect();
    assert!(mbs.len() > 100, "{} GameMapScene-like behaviours", mbs.len());
    assert!(mbs.iter().any(|v| v.get("fullSprite").and_then(|p| p.as_pptr()).is_some()));
}

#[test]
#[ignore]
fn ss_scene_positions() {
    let mut a = Assets::new();
    let files = a.load(&data("ss/bone_01c.bundle")).unwrap();
    let hits: Vec<_> = files.iter().flat_map(|&f| find(&a, f, "Geo Rock 3")).collect();
    assert!(hits.iter().any(|o| near(o.position(), 184.05, 58.46)), "{:?}", hits.iter().map(|o| o.position()).collect::<Vec<_>>());
}
