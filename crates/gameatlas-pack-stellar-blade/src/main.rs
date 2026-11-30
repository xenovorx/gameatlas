//! `gameatlas-pack-stellar-blade`: build the Stellar Blade Map Pack from your own game files.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gameatlas_pack_stellar_blade::build::{self, Options};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Build the GameAtlas map pack for Stellar Blade from your own copy of the game")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build the pack. The game files are only read.
    Build {
        /// The game's `SB/Content/Paks` folder.
        #[arg(long)]
        paks: PathBuf,
        /// Type map dumped from the running game (`SB/Binaries/Win64/ue4ss/Mappings.usmap`).
        #[arg(long)]
        usmap: PathBuf,
        /// Pack folder to write (e.g. ~/.local/share/gameatlas/packs/stellar-blade).
        #[arg(long)]
        out: PathBuf,
        /// Language of the names, as the game names its folders (en, es-MX, ja...).
        #[arg(long, default_value = "en")]
        lang: String,
    },
}

fn main() -> Result<()> {
    let Cmd::Build { paks, usmap, out, lang } = Cli::parse().cmd;
    let t = std::time::Instant::now();
    let s = build::build(&Options { paks, usmap, out: out.clone(), lang })?;
    for w in &s.warnings {
        eprintln!("warning: {w}");
    }
    let list = |m: Vec<String>| m.join(", ");
    println!("markers: {}", list(s.by_category.iter().map(|(k, n)| format!("{k} {n}")).collect()));
    if !s.unplaced.is_empty() {
        println!("not placed by any level: {}", list(s.unplaced.iter().map(|(k, n)| format!("{k} {n}")).collect()));
    }
    println!(
        "{} scenes, {} map layers, {} markers in {} ({:.1} s)",
        s.scenes, s.layers, s.markers, out.display(), t.elapsed().as_secs_f64()
    );
    Ok(())
}
