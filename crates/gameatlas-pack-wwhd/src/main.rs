//! `gameatlas-pack-wwhd`: build The Wind Waker HD Map Pack from your own game files.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gameatlas_pack_wwhd::build::{self, Options};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Build the GameAtlas map pack for The Wind Waker HD from your own copy of the game")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build the pack. The game files are only read.
    Build {
        /// The port folder (holding the game folder) or the game folder itself (`content/Common/Stage`).
        #[arg(long)]
        game: PathBuf,
        /// The TWWHD Randomizer's `logic/data/location_data.yaml` (github.com/SuperDude88/TWWHD-Randomizer).
        #[arg(long)]
        locations: PathBuf,
        /// wwhd-phone-map's data folder with the drawn maps (`islands.json`, `areas.json`, `islands/`, `areas/`).
        /// Without it the pack has markers on a plain sea and no indoor maps.
        #[arg(long)]
        art: Option<PathBuf>,
        /// Pack folder to write (e.g. ~/.local/share/gameatlas/packs/wwhd).
        #[arg(long)]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    let Cmd::Build { game, locations, art, out } = Cli::parse().cmd;
    let t = std::time::Instant::now();
    let s = build::build(&Options { game, locations, art, out: out.clone() })?;
    for w in &s.warnings {
        eprintln!("warning: {w}");
    }
    if !s.skipped.is_empty() {
        println!("skipped {}: {}", s.skipped.len(), s.skipped.join("; "));
    }
    if !s.on_sea_instead.is_empty() {
        println!("no map of their stage, shown at their sea square: {}", s.on_sea_instead.join("; "));
    }
    let kinds: Vec<String> = s.by_kind.iter().map(|(k, n)| format!("{k} {n}")).collect();
    println!(
        "{} markers ({}), {} scenes, {} map layers, {} islands in {} ({:.1} s)",
        s.markers, kinds.join(", "), s.scenes, s.layers, s.overlays, out.display(), t.elapsed().as_secs_f64()
    );
    Ok(())
}
