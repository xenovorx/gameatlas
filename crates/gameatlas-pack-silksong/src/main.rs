//! `gameatlas-pack-silksong`: build the Hollow Knight: Silksong Map Pack from your own game files.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gameatlas_pack_silksong::build::{self, Options};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Build the GameAtlas map pack for Hollow Knight: Silksong from your own copy of the game")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build the pack. The game files are only read.
    Build {
        /// The game folder (`…/common/Hollow Knight Silksong`), its `_Data` folder, or the Addressables folder.
        #[arg(long)]
        game: PathBuf,
        /// Pack folder to write (e.g. ~/.local/share/gameatlas/packs/silksong).
        #[arg(long)]
        out: PathBuf,
        /// Map picture pixels per map unit (the game draws its map at 100).
        #[arg(long, default_value_t = 100.0)]
        px: f64,
    },
}

fn main() -> Result<()> {
    let Cmd::Build { game, out, px } = Cli::parse().cmd;
    let t = std::time::Instant::now();
    let s = build::build(&Options { game, out: out.clone(), px })?;
    for w in &s.warnings {
        eprintln!("warning: {w}");
    }
    let list = |m: &std::collections::BTreeMap<String, usize>| m.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", ");
    println!("markers: {}", list(&s.by_category));
    if s.by_door > 0 {
        println!("{} markers in rooms that are not on the map, shown at the door that leads there", s.by_door);
    }
    if !s.unplaced.is_empty() {
        println!("not placed (scene not on the map, no door found): {}", list(&s.unplaced));
    }
    println!(
        "{} scenes, {} map rooms, map picture {} × {}, {} markers in {} ({:.1} s)",
        s.scenes, s.rooms, s.picture[0], s.picture[1], s.markers, out.display(), t.elapsed().as_secs_f64()
    );
    Ok(())
}
