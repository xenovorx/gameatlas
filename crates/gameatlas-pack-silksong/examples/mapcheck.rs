//! Development aid: does each scene's map rectangle have its tilemap's shape? Union of parts vs the main room.
use gameatlas_pack_silksong::{bundles::Bundles, map, scene};
use std::collections::HashSet;
fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let b = Bundles::index(std::path::Path::new(&args[1]))?;
    let names: HashSet<String> = b.scenes.keys().cloned().collect();
    let mut a = gameatlas_unity::Assets::new();
    let m = map::read(&b, &mut a, &names)?;
    println!("rooms {} pins {} scenes on map {} bounds {:?}", m.rooms.len(), m.pins.len(), m.scenes.len(), m.bounds());
    let mono = std::fs::read(b.bundle_of("CAB-283454ff0b75a987406e2e403b4dec2b").unwrap())?;
    let none = HashSet::new();
    let (mut good_u, mut good_m, mut n) = (0, 0, 0);
    for (name, r) in &m.scenes {
        let Some(p) = b.scenes.get(&name.to_ascii_lowercase()) else { continue };
        let (_, _, sc) = scene::scan(p, &mono, &none, &none)?;
        let Some(t) = sc.tilemap else { continue };
        if r.size[0] == 0.0 { continue; }
        let ratio = |s: [f64; 2]| (s[0] / t[0] as f64) / (s[1] / t[1] as f64);
        let ru = ratio(r.size);
        let main = m.rooms.iter().find(|x| &x.name == name && x.size[0] > 0.0);
        let rm = main.map(|x| ratio(x.size));
        n += 1;
        if (ru - 1.0).abs() < 0.08 { good_u += 1 }
        if rm.is_some_and(|v| (v - 1.0).abs() < 0.08) { good_m += 1 }
        if r.parts.len() > 1 || (ru - 1.0).abs() >= 0.08 {
            println!("{name:28} tiles {:?} union {:.3} main {:?} parts {:?} px/tile {:.4}", t, ru, rm.map(|v| (v * 1000.0).round() / 1000.0), r.parts, r.size[0] / t[0] as f64);
        }
    }
    println!("{n} scenes: union within 8%: {good_u}, main room within 8%: {good_m}");
    Ok(())
}
