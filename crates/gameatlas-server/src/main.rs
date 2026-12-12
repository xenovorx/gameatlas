//! `gameatlas`: serve a live companion map to any browser on the LAN.
//!
//! With no game flags it reads `~/.config/gameatlas/config.toml` (or `--config`): every game listed there, one
//! address. The single-game flags (`--longshot`, `--stellar-blade`, `--telemetry-file`, `--mock`, `--pack`,
//! `--pack-path`) still work: they make a one-game setup and don't read the config file.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use gameatlas_core::{WaypointStore, discover_packs, load_pack, longshot, stellar_blade};
use gameatlas_server::address::PublicUrl;
use gameatlas_server::setup::SetupManager;
use gameatlas_server::updater::{Updater, spawn_background_checker};
use gameatlas_server::{CollectorConfig, Config, GameConfig, Games, hub_router};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use tokio::sync::watch;

#[derive(Parser, Debug)]
#[command(name = "gameatlas", version, about = "Local-first live companion map for PC games, ports and recomps")]
struct Args {
    /// Config file listing the games (default: ~/.config/gameatlas/config.toml, if it exists).
    #[arg(long, value_name = "FILE", conflicts_with_all = ["pack_path", "pack", "mock", "telemetry_file", "longshot", "stellar_blade"])]
    config: Option<PathBuf>,
    /// Port to listen on (default 8791, or the config's `port`).
    #[arg(long)]
    port: Option<u16>,
    /// Address to bind (default 0.0.0.0, or the config's `bind`); 0.0.0.0 lets phones on the LAN connect,
    /// 127.0.0.1 keeps it on this PC.
    #[arg(long)]
    bind: Option<IpAddr>,
    /// Folder holding Map Packs (default: ./packs if present, else the user data folder).
    #[arg(long)]
    packs_dir: Option<PathBuf>,
    /// Load a single pack folder instead of searching a packs folder.
    #[arg(long, conflicts_with = "packs_dir")]
    pack_path: Option<PathBuf>,
    /// Pack id to show (default: `demo` with --mock, else the first pack found).
    #[arg(long)]
    pack: Option<String>,
    /// Walk a fake player around the active pack.
    #[arg(long)]
    mock: bool,
    /// Follow a telemetry JSON file that a mod or script rewrites.
    #[arg(long, conflicts_with = "mock")]
    telemetry_file: Option<PathBuf>,
    /// Follow Longshot (Ocarina of Time) live through its control bridge. Give the game folder or the socket
    /// (default: ./longshot.sock, or the pipe \\.\pipe\longshot.sock on Windows). Needs `HOS_CONTROL=longshot.sock`
    /// in the game folder's longshot_env.txt.
    #[arg(long, value_name = "PATH", num_args = 0..=1, default_missing_value = "", conflicts_with_all = ["mock", "telemetry_file"])]
    longshot: Option<PathBuf>,
    /// Follow Stellar Blade: the UE4SS mod's file (`--telemetry-file`) for the live position, and the save
    /// folder (`--save-dir`) for the save slot and what is done.
    #[arg(long, requires_all = ["telemetry_file", "save_dir"], conflicts_with_all = ["mock", "longshot"])]
    stellar_blade: bool,
    /// Stellar Blade's save folder (`.../SB/Saved/SaveGames/<Steam ID>`).
    #[arg(long, value_name = "DIR", requires = "stellar_blade")]
    save_dir: Option<PathBuf>,
    /// Use this save slot instead of the newest save's.
    #[arg(long, value_name = "NN", requires = "stellar_blade", value_parser = clap::value_parser!(u8).range(0..=99))]
    slot: Option<u8>,
    /// Where waypoints are saved (default: the user data folder's `state`).
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// Don't print the QR code.
    #[arg(long)]
    no_qr: bool,
    /// Open the web UI in your browser after starting.
    #[arg(long, conflicts_with = "no_browser")]
    open: bool,
    /// Don't open a browser automatically.
    #[arg(long)]
    no_browser: bool,
    /// Check GitHub Releases for a newer version and exit.
    #[arg(long, conflicts_with_all = ["mock", "update"])]
    check_update: bool,
    /// Download, verify, and install the latest GameAtlas release and exit.
    #[arg(long, conflicts_with_all = ["mock", "check_update"])]
    update: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Build a Map Pack from your own game files (also available in the browser at /setup).
    Pack {
        #[command(subcommand)]
        game: PackCmd,
    },
}

#[derive(Subcommand, Debug)]
enum PackCmd {
    /// Build the Longshot (Ocarina of Time) Map Pack from its `romfs` folder.
    Longshot {
        #[arg(long)]
        romfs: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        only: Vec<String>,
        #[arg(long)]
        keep_images: bool,
    },
    /// Build the Stellar Blade Map Pack from `SB/Content/Paks` and `Mappings.usmap`.
    StellarBlade {
        #[arg(long)]
        paks: PathBuf,
        #[arg(long)]
        usmap: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = "en")]
        lang: String,
    },
    /// Build The Wind Waker HD Map Pack from your port folder and `location_data.yaml`.
    Wwhd {
        #[arg(long)]
        game: PathBuf,
        #[arg(long)]
        locations: PathBuf,
        #[arg(long)]
        art: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Build the Hollow Knight Map Pack from `hollow_knight_Data`.
    HollowKnight {
        #[arg(long)]
        data: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 100.0)]
        px: f64,
        #[arg(long)]
        geo_rocks: bool,
    },
    /// Build the Hollow Knight: Silksong Map Pack from your game folder.
    Silksong {
        #[arg(long)]
        game: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 100.0)]
        px: f64,
    },
}

fn run_pack_cmd(cmd: PackCmd, default_packs_dir: &std::path::Path) -> Result<()> {
    let t = std::time::Instant::now();
    match cmd {
        PackCmd::Longshot { romfs, out, only, keep_images } => {
            let out = out.unwrap_or_else(|| default_packs_dir.join("oot-longshot"));
            let s = gameatlas_pack_oot_longshot::build::build(
                &romfs,
                &out,
                &gameatlas_pack_oot_longshot::build::Options { only, keep_images },
            )?;
            for skip in &s.skipped {
                eprintln!("skipped {skip}");
            }
            println!(
                "{} scenes, {} map layers, {} markers, {} tracked flags in {} ({:.1} s)",
                s.scenes, s.layers, s.markers, s.flags, out.display(), t.elapsed().as_secs_f64()
            );
        }
        PackCmd::StellarBlade { paks, usmap, out, lang } => {
            let out = out.unwrap_or_else(|| default_packs_dir.join("stellar-blade"));
            let s = gameatlas_pack_stellar_blade::build::build(&gameatlas_pack_stellar_blade::build::Options {
                paks,
                usmap,
                out: out.clone(),
                lang,
            })?;
            for w in &s.warnings {
                eprintln!("warning: {w}");
            }
            println!(
                "{} scenes, {} map layers, {} markers in {} ({:.1} s)",
                s.scenes, s.layers, s.markers, out.display(), t.elapsed().as_secs_f64()
            );
        }
        PackCmd::Wwhd { game, locations, art, out } => {
            let out = out.unwrap_or_else(|| default_packs_dir.join("wwhd"));
            let s = gameatlas_pack_wwhd::build::build(&gameatlas_pack_wwhd::build::Options {
                game,
                locations,
                art,
                out: out.clone(),
            })?;
            for w in &s.warnings {
                eprintln!("warning: {w}");
            }
            println!(
                "{} markers, {} scenes, {} map layers, {} islands in {} ({:.1} s)",
                s.markers, s.scenes, s.layers, s.overlays, out.display(), t.elapsed().as_secs_f64()
            );
        }
        PackCmd::HollowKnight { data, out, px, geo_rocks } => {
            let out = out.unwrap_or_else(|| default_packs_dir.join("hollow-knight"));
            let s = gameatlas_pack_hollow_knight::build::build(&gameatlas_pack_hollow_knight::build::Options {
                data,
                out: out.clone(),
                px,
                geo_rocks,
            })?;
            for w in &s.warnings {
                eprintln!("warning: {w}");
            }
            println!(
                "{} levels, {} map rooms, {} markers, {} icons in {} ({:.1} s)",
                s.levels, s.rooms, s.markers, s.icons, out.display(), t.elapsed().as_secs_f64()
            );
        }
        PackCmd::Silksong { game, out, px } => {
            let out = out.unwrap_or_else(|| default_packs_dir.join("silksong"));
            let s = gameatlas_pack_silksong::build::build(&gameatlas_pack_silksong::build::Options {
                game,
                out: out.clone(),
                px,
            })?;
            for w in &s.warnings {
                eprintln!("warning: {w}");
            }
            println!(
                "{} scenes, {} map rooms, {} markers, {} icons in {} ({:.1} s)",
                s.scenes, s.rooms, s.markers, s.icons, out.display(), t.elapsed().as_secs_f64()
            );
        }
    }
    Ok(())
}

fn open_in_browser(url: &str) {
    #[cfg(windows)]
    let res = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(target_os = "macos")]
    let res = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let res = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = res {
        tracing::debug!("could not open browser for {url}: {e}");
    }
}

fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("gameatlas");
    }
    if cfg!(windows)
        && let Some(d) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(d).join("gameatlas");
    }
    if let Some(h) = std::env::var_os("HOME") {
        let home = PathBuf::from(h);
        return if cfg!(target_os = "macos") {
            home.join("Library/Application Support/gameatlas")
        } else {
            home.join(".local/share/gameatlas")
        };
    }
    PathBuf::from(".gameatlas")
}

fn print_qr(url: &str) {
    use qrcode::{QrCode, render::unicode::Dense1x2};
    match QrCode::new(url.as_bytes()) {
        Ok(code) => {
            let art = code
                .render::<Dense1x2>()
                .dark_color(Dense1x2::Light)
                .light_color(Dense1x2::Dark)
                .quiet_zone(true)
                .build();
            println!("{art}");
        }
        Err(e) => tracing::warn!("QR code: {e}"),
    }
}

/// The single-game flags as a one-game setup; `None` when none was given.
fn legacy_game(args: &Args, packs: &[gameatlas_core::Pack]) -> Result<Option<GameConfig>> {
    let collector = if args.mock {
        CollectorConfig::Mock
    } else if let (true, Some(t), Some(s)) = (args.stellar_blade, &args.telemetry_file, &args.save_dir) {
        CollectorConfig::StellarBlade { telemetry_file: t.clone(), save_dir: s.clone(), slot: args.slot }
    } else if let Some(t) = &args.telemetry_file {
        CollectorConfig::TelemetryFile { telemetry_file: t.clone() }
    } else if let Some(arg) = &args.longshot {
        CollectorConfig::Longshot { socket: (!arg.as_os_str().is_empty()).then(|| arg.clone()) }
    } else if args.pack.is_some() || args.pack_path.is_some() {
        CollectorConfig::None
    } else {
        return Ok(None);
    };
    let want = args
        .pack
        .clone()
        .or_else(|| args.mock.then(|| "demo".to_string()))
        .or_else(|| args.longshot.is_some().then(|| longshot::GAME_ID.to_string()))
        .or_else(|| args.stellar_blade.then(|| stellar_blade::GAME_ID.to_string()));
    let pack = match want {
        Some(id) if packs.iter().any(|p| p.id() == id) => id,
        Some(id) if args.pack.is_some() => bail!("pack `{id}` not found"),
        Some(id) => id, // the game's own id: it runs without a map (warned about later)
        None => match packs.first() {
            Some(p) => p.id().to_string(),
            None => "game".to_string(),
        },
    };
    if args.mock && !packs.iter().any(|p| p.id() == pack) {
        bail!("--mock needs a pack (none found)");
    }
    Ok(Some(GameConfig { pack, pack_path: None, collector }))
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow_and_update() {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let orig_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let exe_path = std::env::current_exe().context("locating current gameatlas executable")?;
    let mut args = Args::parse();
    if let Some(Cmd::Pack { game }) = args.cmd.take() {
        let dir = args.packs_dir.clone().unwrap_or_else(|| data_dir().join("packs"));
        return run_pack_cmd(game, &dir);
    }
    let single = args.mock
        || args.telemetry_file.is_some()
        || args.longshot.is_some()
        || args.stellar_blade
        || args.pack.is_some()
        || args.pack_path.is_some();

    // The config file: --config, else the default one if it exists (never with the single-game flags).
    let config = match &args.config {
        Some(p) => Config::load(p)?,
        None if single => Config::default(),
        None => match Config::default_path().filter(|p| p.is_file()) {
            Some(p) => {
                tracing::info!("config {}", p.display());
                Config::load(&p)?
            }
            None => Config::default(),
        },
    };

    let updater = Updater::new(config.update.clone()).with_exe_path(exe_path.clone());
    if args.check_update {
        let st = updater.check().await;
        if !st.checked_ok {
            bail!("{}", st.error.unwrap_or_else(|| "update check failed".into()));
        }
        if st.has_update {
            println!(
                "Update available: v{} (installed v{})\n{}",
                st.latest_version.as_deref().unwrap_or("?"),
                st.current_version,
                st.release_url.as_deref().unwrap_or("")
            );
        } else {
            println!("GameAtlas v{} is up to date.", st.current_version);
        }
        return Ok(());
    }
    if args.update {
        let res = updater.apply().await?;
        println!("Updated to v{} ({}).", res.version, res.updated_binaries.join(", "));
        return Ok(());
    }

    let packs_dir = args.packs_dir.clone().or_else(|| config.packs_dir.clone()).unwrap_or_else(|| {
        let local = PathBuf::from("packs");
        if local.is_dir() { local } else { data_dir().join("packs") }
    });
    let packs = if let Some(p) = &args.pack_path {
        vec![load_pack(p).with_context(|| format!("loading pack {}", p.display()))?]
    } else if packs_dir.is_dir() {
        discover_packs(&packs_dir)?
    } else {
        tracing::warn!("no packs folder at {}", packs_dir.display());
        Vec::new()
    };
    for p in &packs {
        tracing::info!("pack {} ({}) in {}", p.id(), p.bundle.manifest.name, p.dir.display());
    }

    let games: Vec<GameConfig> = if let Some(g) = legacy_game(&args, &packs)? {
        vec![g]
    } else if !config.games.is_empty() {
        config.games.clone()
    } else {
        // Nothing set up: every pack, map only.
        if !packs.is_empty() {
            tracing::info!("no games set up: showing every pack without live data (see --help for config.toml)");
        }
        packs.iter().map(|p| GameConfig { pack: p.id().to_string(), pack_path: None, collector: CollectorConfig::None }).collect()
    };

    let port = args.port.or(config.port).unwrap_or(8791);
    let bind = args.bind.or(config.bind).unwrap_or(IpAddr::from([0, 0, 0, 0]));
    let public = PublicUrl::for_bind(bind, port);
    let url = public.get();

    let config_path = args.config.clone().or_else(Config::default_path).unwrap_or_else(|| data_dir().join("config.toml"));
    let setup = SetupManager::new(config_path, packs_dir, data_dir());
    let state_dir = args.state_dir.clone().or_else(|| config.state_dir.clone()).unwrap_or_else(|| data_dir().join("state"));
    let games = Games::start_with_setup(
        &games,
        packs,
        Some(WaypointStore::new(state_dir)),
        public,
        gameatlas_server::games::LIVE_FOR_MS,
        updater.clone(),
        setup,
    )?;
    if config.update.enabled && !args.mock {
        spawn_background_checker(updater.clone());
    }
    let no_games = games.list().is_empty();
    if no_games {
        tracing::info!("no games set up yet — open http://localhost:{port}/setup in a browser");
    }

    let addr = SocketAddr::new(bind, port);
    let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))?;
    let local_ui = if no_games {
        format!("http://localhost:{port}/setup")
    } else {
        format!("http://localhost:{port}/")
    };
    println!("\nGameAtlas {} on {url}  (this PC: {local_ui})", env!("CARGO_PKG_VERSION"));
    if !args.no_qr {
        print_qr(&url);
    }
    println!("Scan with your phone (same Wi-Fi), or use \"Add a phone\" in the page's menu. Ctrl+C stops.\n");

    let should_open = args.open || (!args.no_browser && !args.no_qr && !args.mock && (cfg!(windows) || no_games));
    if should_open {
        open_in_browser(&local_ui);
    }

    let mut shutdown_rx = updater.subscribe_shutdown();
    let mut shutdown_graceful = shutdown_rx.clone();
    let updater_sig = updater.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            updater_sig.trigger_stop();
        }
    });
    {
        use std::future::IntoFuture;
        let server = axum::serve(listener, hub_router(games))
            .with_graceful_shutdown(async move {
                wait_for_shutdown(&mut shutdown_graceful).await;
            })
            .into_future();
        tokio::pin!(server);
        tokio::select! {
            res = &mut server => { res?; }
            _ = async {
                wait_for_shutdown(&mut shutdown_rx).await;
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            } => {
                tracing::debug!("shutdown grace window elapsed; stopping listener");
            }
        }
    }

    if updater.should_restart() {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            tracing::info!("restarting into updated binary {}", exe_path.display());
            let err = std::process::Command::new(&exe_path).args(&orig_args).exec();
            return Err(err).with_context(|| format!("exec {}", exe_path.display()));
        }
        #[cfg(windows)]
        {
            tracing::info!("restarting into updated binary {}", exe_path.display());
            std::process::Command::new(&exe_path)
                .args(&orig_args)
                .spawn()
                .with_context(|| format!("spawning {}", exe_path.display()))?;
        }
    }
    Ok(())
}
