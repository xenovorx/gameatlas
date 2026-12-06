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
    /// List (and with --dump, save as PNG) the sprites in some game files whose names contain a word: for
    /// finding icons. Only reads the files.
    Sprites {
        /// Asset files or bundles to load.
        files: Vec<PathBuf>,
        /// Only sprites whose name contains one of these (case ignored).
        #[arg(long)]
        grep: Vec<String>,
        /// Save each one as `<dir>/<name>.png`.
        #[arg(long)]
        dump: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let (game, out, px) = match Cli::parse().cmd {
        Cmd::Build { game, out, px } => (game, out, px),
        Cmd::Sprites { files, grep, dump } => return sprites(&files, &grep, dump.as_deref()),
    };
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
        "{} scenes, {} map rooms, map picture {} × {}, {} markers, {} icons in {} ({:.1} s)",
        s.scenes, s.rooms, s.picture[0], s.picture[1], s.markers, s.icons, out.display(), t.elapsed().as_secs_f64()
    );
    Ok(())
}

fn sprites(files: &[PathBuf], grep: &[String], dump: Option<&std::path::Path>) -> Result<()> {
    let mut a = gameatlas_unity::Assets::new();
    for f in files {
        if let Err(e) = a.load(f) {
            eprintln!("skipped {}: {e:#}", f.display());
        }
    }
    let grep: Vec<String> = grep.iter().map(|g| g.to_lowercase()).collect();
    let found = a.sprites_named(|n| grep.is_empty() || grep.iter().any(|g| n.to_lowercase().contains(g)));
    if let Some(d) = dump {
        std::fs::create_dir_all(d)?;
    }
    for (s, name) in found {
        let Ok(info) = a.sprite(s) else { continue };
        println!("{name}\t{}x{}", info.rect[2], info.rect[3]);
        if let Some(d) = dump {
            match a.sprite_image(s) {
                Ok(img) => build::write_png(&img, &d.join(format!("{}.png", name.replace('/', "_"))))?,
                Err(e) => eprintln!("{name}: {e:#}"),
            }
        }
    }
    Ok(())
}
