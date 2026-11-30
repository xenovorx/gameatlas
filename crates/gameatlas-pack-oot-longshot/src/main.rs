//! `gameatlas-pack-oot-longshot`: build the Longshot Map Pack from your own game files.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gameatlas_pack_oot_longshot::{bntx, build, byml, romfs::Romfs};
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Build the GameAtlas map pack for Longshot (OoT) from your own romfs")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build the pack from the game's romfs folder into a pack folder.
    Build {
        /// Longshot's `game/romfs` folder.
        #[arg(long)]
        romfs: PathBuf,
        /// Pack folder to write (e.g. ~/.local/share/gameatlas/packs/oot-longshot).
        #[arg(long)]
        out: PathBuf,
        /// Only these scenes (e.g. --only FireTemple --only HyruleField).
        #[arg(long)]
        only: Vec<String>,
        /// Don't re-decode pictures that already exist.
        #[arg(long)]
        keep_images: bool,
    },
    /// Decode one texture (`UI/CustomTex/Map/...bntx.zs`) to a PNG.
    Texture { romfs: PathBuf, file: String, out: PathBuf },
    /// Decode every texture of a multi-texture BNTX whose name contains FILTER into OUT/<name>.png.
    Textures { romfs: PathBuf, file: String, out: PathBuf, #[arg(long, default_value = "")] filter: String },
    /// Print a BYML file (`...byml.zs`) as JSON.
    Byml { romfs: PathBuf, file: String },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Build { romfs, out, only, keep_images } => {
            let t = std::time::Instant::now();
            let s = build::build(&romfs, &out, &build::Options { only, keep_images })?;
            for skip in &s.skipped {
                eprintln!("skipped {skip}");
            }
            println!(
                "{} scenes, {} map layers, {} markers, {} tracked flags in {} ({:.1} s)",
                s.scenes, s.layers, s.markers, s.flags, out.display(), t.elapsed().as_secs_f64()
            );
        }
        Cmd::Texture { romfs, file, out } => {
            let fs = Romfs::open(&romfs)?;
            let data = fs.read(&file)?;
            let ti = bntx::info(&data)?;
            eprintln!("{} {:#06x} {}x{}", ti.name, ti.format, ti.width, ti.height);
            bntx::write_png(&bntx::decode(&data)?, &out)?;
        }
        Cmd::Textures { romfs, file, out, filter } => {
            let fs = Romfs::open(&romfs)?;
            let data = fs.read(&file)?;
            std::fs::create_dir_all(&out)?;
            for ti in bntx::textures(&data)?.iter().filter(|t| t.name.contains(&filter)) {
                match bntx::decode_texture(&data, ti) {
                    Ok(img) => bntx::write_png(&img, &out.join(format!("{}.png", ti.name)))?,
                    Err(e) => eprintln!("{}: {e:#}", ti.name),
                }
                eprintln!("{} {:#06x} {}x{}", ti.name, ti.format, ti.width, ti.height);
            }
        }
        Cmd::Byml { romfs, file } => {
            let fs = Romfs::open(&romfs)?;
            println!("{}", serde_json::to_string_pretty(&byml::parse(&fs.read(&file)?)?)?);
        }
    }
    Ok(())
}
