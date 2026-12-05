//! `cargo run -p gameatlas-unity --example dump -- <file> [class id]`: list a Unity file's objects by class and
//! try to decode every object (or those of one class), counting failures.

use gameatlas_unity::{Bundle, SerializedFile, bundle};
use std::collections::BTreeMap;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("file");
    let only: Option<i32> = args.get(2).and_then(|s| s.parse().ok());
    let raw = std::fs::read(path)?;
    let files = if bundle::is_bundle(&raw) {
        let b = Bundle::parse(&raw)?;
        println!("bundle v{} unity {:?}", b.format, b.unity_version);
        b.files.into_iter().map(|f| (f.path, f.data)).collect()
    } else {
        vec![(path.clone(), raw)]
    };
    for (name, data) in files {
        if !gameatlas_unity::serialized::looks_serialized(&data) {
            println!("{name}: {} bytes of data", data.len());
            continue;
        }
        let f = SerializedFile::parse(name.clone(), data)?;
        println!("{name}: v{} unity {} type trees {} objects {} externals {:?}", f.version, f.unity_version, f.type_trees, f.objects.len(), f.externals.iter().map(|e| e.path.as_str()).collect::<Vec<_>>());
        let mut by: BTreeMap<i32, (usize, usize, String, usize)> = BTreeMap::new();
        for o in &f.objects {
            let e = by.entry(o.class_id).or_default();
            e.0 += 1;
            if only.is_none_or(|c| c == o.class_id) {
                match f.read_prefix(o) {
                    Err(err) => {
                        if e.1 == 0 { e.2 = format!("{err:#}"); }
                        e.1 += 1;
                    }
                    Ok((_, rest)) if !rest.is_empty() => e.3 += 1,
                    Ok(_) => {}
                }
            }
        }
        for (c, (n, bad, first, short)) in by {
            println!("  class {c:>10}: {n:>6} objects, {bad} failed, {short} not read to the end {}", if bad > 0 { &first } else { "" });
        }
    }
    Ok(())
}
