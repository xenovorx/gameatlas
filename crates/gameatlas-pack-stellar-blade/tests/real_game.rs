//! Checks against a real copy of the game. Ignored by default (no game data in this repo):
//!
//! ```sh
//! GAMEATLAS_SB_PAKS=<.../SB/Content/Paks> GAMEATLAS_SB_RESEARCH=<folder with Mappings.usmap, tables/> \
//!   cargo test --release -p gameatlas-pack-stellar-blade --test real_game -- --ignored --nocapture
//! ```

use anyhow::{Context, Result};
use gameatlas_pack_stellar_blade::datatable::{TABLES, read_datatable, read_string_table};
use gameatlas_pack_stellar_blade::iostore::Store;
use gameatlas_pack_stellar_blade::props::PropReader;
use gameatlas_pack_stellar_blade::texture;
use gameatlas_pack_stellar_blade::usmap::Usmap;
use gameatlas_pack_stellar_blade::zen::{ObjectKind, Package, ScriptObjects};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

fn env(name: &str) -> Result<PathBuf> {
    Ok(std::env::var_os(name).with_context(|| format!("set {name}"))?.into())
}

fn open() -> Result<(Store, Usmap, PathBuf)> {
    let research = env("GAMEATLAS_SB_RESEARCH")?;
    let usmap = Usmap::parse(&std::fs::read(research.join("Mappings.usmap"))?)?;
    Ok((Store::open(&env("GAMEATLAS_SB_PAKS")?)?, usmap, research))
}

/// The research reader rounded plain floats to 4 decimals, so compare numbers loosely.
fn diff(ours: &Value, theirs: &Value, path: &str, out: &mut Vec<String>) {
    match (ours, theirs) {
        (Value::Object(a), Value::Object(b)) => {
            for k in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                match (a.get(k), b.get(k)) {
                    (Some(x), Some(y)) => diff(x, y, &format!("{path}.{k}"), out),
                    (x, y) => out.push(format!("{path}.{k}: ours {x:?}, research {y:?}")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff(x, y, &format!("{path}[{i}]"), out);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            let (x, y) = (a.as_f64().unwrap_or(f64::NAN), b.as_f64().unwrap_or(f64::NAN));
            if (x - y).abs() > 1e-3_f64.max(x.abs() * 1e-6) {
                out.push(format!("{path}: ours {x}, research {y}"));
            }
        }
        _ if ours != theirs => out.push(format!("{path}: ours {ours}, research {theirs}")),
        _ => {}
    }
}

#[test]
#[ignore = "needs the player's own game files"]
fn tables_match_the_research_decodes() -> Result<()> {
    let (mut store, usmap, research) = open()?;
    let mut bad = 0;
    for (table, row_struct) in TABLES {
        let pkg = Package::parse(store.read(&format!("SB/Content/Local/Data/{table}.uasset"))?)?;
        let rows = read_datatable(&pkg, &usmap, row_struct).with_context(|| table.to_string())?;
        let expected: Value = serde_json::from_slice(&std::fs::read(research.join(format!("tables/{table}.json")))?)?;
        let mut diffs = Vec::new();
        diff(&Value::Object(rows.clone()), &expected, table, &mut diffs);
        println!("{table}: {} rows, {} differences", rows.len(), diffs.len());
        diffs.iter().take(5).for_each(|d| println!("  {d}"));
        bad += diffs.len();
    }
    assert_eq!(bad, 0);
    Ok(())
}

#[test]
#[ignore = "needs the player's own game files"]
fn string_tables_decode() -> Result<()> {
    let (mut store, usmap, _) = open()?;
    let paths: Vec<String> = store.paths().iter().filter(|p| p.contains("Local/Localize/") && p.contains("StringTable") && p.ends_with(".uasset")).map(|p| p.to_string()).collect();
    let mut all = HashMap::new();
    for path in &paths {
        let texts = read_string_table(&Package::parse(store.read(path)?)?, &usmap).with_context(|| path.clone())?;
        println!("{}: {} texts", path.rsplit('/').next().unwrap_or(path), texts.len());
        all.extend(texts);
    }
    for key in ["item_Can_001_Name", "item_Can_Function"] {
        println!("{key}: {:?}", all.get(key));
        assert!(all.get(key).is_some_and(|t| !t.is_empty()));
    }
    Ok(())
}

#[test]
#[ignore = "needs the player's own game files"]
fn levels_match_the_research_spawn_points() -> Result<()> {
    let (mut store, usmap, research) = open()?;
    let script = ScriptObjects::load(&mut store)?;
    let paths: Vec<String> = store.paths().iter().filter(|p| p.ends_with(".umap")).map(|p| p.to_string()).collect();
    let (mut points, mut volumes, mut failed) = (BTreeMap::new(), 0, Vec::new());
    for path in &paths {
        let pkg = match store.read(path).and_then(Package::parse) {
            Ok(p) => p,
            Err(e) => {
                failed.push(format!("{path}: {e:#}"));
                continue;
            }
        };
        for (i, e) in pkg.exports.iter().enumerate() {
            let class = (e.class.kind() == ObjectKind::ScriptImport).then(|| script.name(e.class)).flatten();
            let Some(class @ ("SBSpawnPoint" | "SBWorldMapVolume")) = class else { continue };
            match PropReader::export(&pkg, &usmap, i)?.properties(class) {
                Ok(p) if class == "SBSpawnPoint" => {
                    let level = path.split("/Content/").nth(1).unwrap_or(path);
                    points.insert((level.to_string(), e.name.clone()), p.get("SpawnPointName").cloned().unwrap_or(Value::Null));
                }
                Ok(_) => volumes += 1,
                Err(err) => failed.push(format!("{path} {}: {err:#}", e.name)),
            }
        }
    }
    let expected: Value = serde_json::from_slice(&std::fs::read(research.join("spawnpoints.json"))?)?;
    let theirs: BTreeMap<(String, String), Value> = expected["spawn_points"]
        .as_array()
        .context("spawn_points")?
        .iter()
        .map(|p| ((p["level"].as_str().unwrap_or("").to_string(), p["actor"].as_str().unwrap_or("").to_string()), p["name"].clone()))
        .collect();
    println!("{} levels, {} spawn points (research {}), {volumes} map volumes, {} failures", paths.len(), points.len(), theirs.len(), failed.len());
    failed.iter().take(5).for_each(|f| println!("  {f}"));
    assert!(failed.is_empty());
    assert_eq!(points, theirs);
    assert_eq!(volumes, expected["map_volumes"].as_array().map_or(0, Vec::len));
    Ok(())
}

#[test]
#[ignore = "needs the player's own game files"]
fn map_textures_decode() -> Result<()> {
    let (mut store, usmap, research) = open()?;
    let paths: Vec<String> = store.paths().iter().filter(|p| p.contains("Art/UI/Texture/Map/") && p.ends_with(".uasset")).map(|p| p.to_string()).collect();
    let (mut formats, mut failed, mut compared) = (BTreeMap::new(), Vec::new(), 0);
    for path in &paths {
        let pkg = Package::parse(store.read(path)?)?;
        // Materials and render targets live in the same folder: only textures here.
        if !pkg.names.iter().any(|n| n.starts_with("PF_")) {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".uasset");
        let result = texture::parse(&pkg, &usmap).and_then(|t| Ok((t.decode(&mut store, path)?, t.format)));
        let (image, format) = match result {
            Ok(r) => r,
            // HDR render targets, which a map pack doesn't use.
            Err(e) if format!("{e:#}").contains("PF_FloatRGBA") => {
                println!("{name}: skipped (PF_FloatRGBA)");
                continue;
            }
            Err(e) => {
                failed.push(format!("{name}: {e:#}"));
                continue;
            }
        };
        *formats.entry(format.clone()).or_insert(0) += 1;
        if name == "Map_WasteLand" {
            // Wave-1 research (4b2 step 1): the map art has a pale fill outside the area (alpha 0)
            // and alpha is a near-binary area mask covering about 15% of the picture.
            let p = &image.data[..4];
            assert!(p[0].abs_diff(188) <= 8 && p[1].abs_diff(230) <= 8 && p[2].abs_diff(251) <= 8 && p[3] == 0, "Map_WasteLand (0,0) = {p:?}");
            let alpha: Vec<u8> = image.data.iter().skip(3).step_by(4).copied().collect();
            let inside = alpha.iter().filter(|&&a| a >= 128).count() as f64 / alpha.len() as f64;
            let binary = alpha.iter().filter(|&&a| !(16..=239).contains(&a)).count() as f64 / alpha.len() as f64;
            assert!((0.10..0.25).contains(&inside) && binary > 0.97, "Map_WasteLand alpha: inside {inside:.3}, near-binary {binary:.3}");
        }
        // The research previews are every 4th pixel of the full picture. Its decoder has a bug for
        // 2048² BGRA textures: it matches the mip header too early and starts 15 bytes before the
        // pixels, so compare those against our pixels shifted the same way.
        let Ok(file) = std::fs::File::open(research.join(format!("maps/{name}_small.png"))) else { continue };
        let mut reader = png::Decoder::new(std::io::BufReader::new(file)).read_info()?;
        let mut small = vec![0; reader.output_buffer_size().context("preview size")?];
        let info = reader.next_frame(&mut small)?;
        assert_eq!((info.width * 4, info.height * 4), (image.width, image.height), "{name}");
        let shift = if format == "PF_B8G8R8A8" && image.width == 2048 { 15 } else { 0 };
        let swap = |i: usize| i ^ if i.is_multiple_of(2) { 2 } else { 0 }; // BGRA <-> RGBA channel order
        let mut worst = 0;
        // The first preview row would reach back into the header: skip it.
        for y in 1..info.height {
            for x in 0..info.width {
                let a = ((y * 4 * image.width + x * 4) * 4) as usize;
                let b = ((y * info.width + x) * 4) as usize;
                // Two relief previews were saved opaque, so their alpha can't be compared.
                let channels = if shift != 0 && name.contains("RT_Tex_BG") { 3 } else { 4 };
                for c in 0..channels {
                    let ours = if shift == 0 { image.data[a + c] } else { image.data[swap(swap(a + c) - shift)] };
                    worst = worst.max(ours.abs_diff(small[b + c]));
                }
            }
        }
        println!("{name} {format}: largest channel difference from the research preview {worst}");
        // DXT interpolation rounds differently between decoders.
        assert!(worst <= if format == "PF_B8G8R8A8" { 0 } else { 8 }, "{name}");
        compared += 1;
    }
    println!("{formats:?}, {compared} compared, {} failed", failed.len());
    failed.iter().for_each(|f| println!("  {f}"));
    assert!(failed.is_empty() && compared > 0);
    Ok(())
}
