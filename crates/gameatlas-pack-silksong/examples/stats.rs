//! Development aid: `cargo run --release -p gameatlas-pack-silksong --example stats -- <aa folder> [scripts,to,list]`
//! counts, over every scene bundle, how many scenes use each script, and lists objects of the named scripts.
use gameatlas_pack_silksong::{bundles::Bundles, scene};
use std::collections::{BTreeMap, HashSet};
fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let b = Bundles::index(std::path::Path::new(&args[1]))?;
    let mono = std::fs::read(b.bundle_of("CAB-283454ff0b75a987406e2e403b4dec2b").unwrap())?;
    let list: Vec<String> = args.get(2).map(|s| s.split(',').map(String::from).collect()).unwrap_or_default();
    let want: HashSet<&str> = list.iter().map(String::as_str).collect();
    let scenes: Vec<_> = b.scenes.iter().collect();
    let out = std::sync::Mutex::new((BTreeMap::<String, (usize, usize)>::new(), Vec::new()));
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((name, path)) = scenes.get(i) else { break };
                match scene::scan(path, &mono, &want, &want) {
                    Ok((_, _, sc)) => {
                        let mut o = out.lock().unwrap();
                        for (k, n) in sc.scripts {
                            let e = o.0.entry(k).or_default();
                            e.0 += 1;
                            e.1 += n;
                        }
                        for bh in sc.behaviours {
                            o.1.push(format!("{name}\t{}\t{}\t{:.2},{:.2}\t{}\t{}", bh.script, bh.path, bh.pos[0], bh.pos[1], bh.active, bh.fields.map(|v| format!("{v:?}")).unwrap_or_default().chars().take(400).collect::<String>()));
                        }
                    }
                    Err(e) => eprintln!("{name}: {e:#}"),
                }
            });
        }
    });
    let (counts, mut lines) = out.into_inner().unwrap();
    if list.is_empty() {
        for (k, (sc, n)) in counts {
            println!("{sc:>4} scenes {n:>6}  {k}");
        }
    }
    lines.sort();
    for l in lines {
        println!("{l}");
    }
    Ok(())
}
