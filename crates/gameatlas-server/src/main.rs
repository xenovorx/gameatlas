//! `gameatlas`: serve a live companion map to any browser on the LAN.

use anyhow::{Context, Result, bail};
use clap::Parser;
use gameatlas_core::{
    FileWatcherCollector, Hub, LongshotCollector, LongshotRules, MockCollector, SaveRules, StellarBladeCollector,
    WaypointStore, WwhdCollector, discover_packs, load_pack, longshot, spawn_collector, stellar_blade, wwhd,
};
use gameatlas_server::{AppState, router, spawn_slot_follower};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "gameatlas", version, about = "Local-first live companion map for PC games, ports and recomps")]
struct Args {
    /// Port to listen on (8791 while wwhd-phone-map still uses 8790).
    #[arg(long, default_value_t = 8791)]
    port: u16,
    /// Address to bind; 0.0.0.0 lets phones on the LAN connect, 127.0.0.1 keeps it on this PC.
    #[arg(long, default_value = "0.0.0.0")]
    bind: IpAddr,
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
    /// Follow The Wind Waker HD (the recomp port): give the port folder. Reads the Phone Map QR mod's live.bin
    /// and the save (cking.sav). Temporary flag until the config file takes it (Phase 5d).
    #[arg(long, value_name = "PORT_DIR", conflicts_with_all = ["mock", "telemetry_file", "longshot", "stellar_blade"])]
    wwhd: Option<PathBuf>,
    /// Also write the in-game QR code (the Phone Map QR mod's url.txt and picture) for this server's address.
    #[arg(long, requires = "wwhd")]
    wwhd_qr: bool,
    /// Where waypoints are saved (default: the user data folder's `state`).
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// Don't print the QR code.
    #[arg(long)]
    no_qr: bool,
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

/// The address other devices on the LAN reach this PC at (no packet is sent).
fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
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

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();

    let packs = if let Some(p) = &args.pack_path {
        vec![load_pack(p).with_context(|| format!("loading pack {}", p.display()))?]
    } else {
        let dir = args.packs_dir.clone().unwrap_or_else(|| {
            let local = PathBuf::from("packs");
            if local.is_dir() { local } else { data_dir().join("packs") }
        });
        if dir.is_dir() {
            discover_packs(&dir)?
        } else {
            tracing::warn!("no packs folder at {}", dir.display());
            Vec::new()
        }
    };
    let want = args
        .pack
        .clone()
        .or_else(|| args.mock.then(|| "demo".to_string()))
        .or_else(|| args.longshot.is_some().then(|| longshot::GAME_ID.to_string()))
        .or_else(|| args.stellar_blade.then(|| stellar_blade::GAME_ID.to_string()))
        .or_else(|| args.wwhd.is_some().then(|| wwhd::GAME_ID.to_string()));
    let active = match &want {
        Some(id) => match packs.iter().position(|p| p.id() == id) {
            Some(i) => Some(i),
            None if args.pack.is_some() => bail!("pack `{id}` not found"),
            None => (!packs.is_empty()).then_some(0),
        },
        None => (!packs.is_empty()).then_some(0),
    };
    for (i, p) in packs.iter().enumerate() {
        let mark = if Some(i) == active { "*" } else { " " };
        tracing::info!("{mark} pack {} ({}) in {}", p.id(), p.bundle.manifest.name, p.dir.display());
    }

    let store = WaypointStore::new(args.state_dir.clone().unwrap_or_else(|| data_dir().join("state")));
    let initial = match active.map(|i| &packs[i]) {
        Some(p) => store.load(&p.bundle.manifest.game_id, None).unwrap_or_default(),
        None => Default::default(),
    };
    let hub = Hub::new(initial);

    if args.mock {
        let Some(i) = active else { bail!("--mock needs a pack (none found)") };
        spawn_collector(MockCollector::new(packs[i].bundle.clone()), hub.clone());
    } else if let (true, Some(path), Some(saves)) = (args.stellar_blade, &args.telemetry_file, &args.save_dir) {
        let pack = active.map(|i| &packs[i]).filter(|p| p.bundle.manifest.game_id == stellar_blade::GAME_ID);
        if pack.is_none() {
            tracing::warn!("no {} pack: there is no map to show the player on", stellar_blade::GAME_ID);
        }
        let rules = match pack {
            Some(p) => SaveRules::load(&p.dir)?.unwrap_or_else(|| {
                tracing::warn!("the pack has no save_rules.toml: only items and cans will show as done");
                Default::default()
            }),
            None => SaveRules::default(),
        };
        spawn_collector(StellarBladeCollector::new(path, saves, args.slot).with_rules(rules), hub.clone());
    } else if let Some(dir) = &args.wwhd {
        let pack = active.map(|i| &packs[i]).filter(|p| p.bundle.manifest.game_id == wwhd::GAME_ID);
        let stages = match pack {
            Some(p) => wwhd::load_stages(&p.dir)?.unwrap_or_default(),
            None => {
                tracing::warn!("no {} pack: build one with gameatlas-pack-wwhd", wwhd::GAME_ID);
                Default::default()
            }
        };
        let (live, save) = wwhd::port_paths(dir);
        spawn_collector(WwhdCollector::new(live, save).with_stages(stages), hub.clone());
    } else if let Some(path) = &args.telemetry_file {
        spawn_collector(FileWatcherCollector::new(path), hub.clone());
    } else if let Some(arg) = &args.longshot {
        let socket = longshot::socket_path((!arg.as_os_str().is_empty()).then_some(arg.as_path()));
        let pack = active.map(|i| &packs[i]).filter(|p| p.bundle.manifest.game_id == longshot::GAME_ID);
        if pack.is_none() {
            tracing::warn!("no {} pack: the map stays empty (build one with gameatlas-pack-oot-longshot)", longshot::GAME_ID);
        }
        let rules = match pack {
            Some(p) => LongshotRules::load(&p.dir)?.unwrap_or_default(),
            None => LongshotRules::default(),
        };
        let north = pack.map(|p| p.bundle.manifest.north).unwrap_or_default();
        spawn_collector(LongshotCollector::new(socket, rules, north), hub.clone());
    } else {
        tracing::info!("no collector: pass --mock, --longshot, --stellar-blade, --wwhd or --telemetry-file <path>");
    }

    let state = AppState::new(hub, packs, active, Some(store));
    spawn_slot_follower(state.clone());
    let addr = SocketAddr::new(args.bind, args.port);
    let listener = tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))?;

    let host = if args.bind.is_unspecified() { lan_ip().unwrap_or(IpAddr::from([127, 0, 0, 1])) } else { args.bind };
    let url = match host {
        IpAddr::V6(v6) => format!("http://[{v6}]:{}/", args.port),
        IpAddr::V4(v4) => format!("http://{v4}:{}/", args.port),
    };
    println!("\nGameAtlas {} on {url}  (this PC: http://localhost:{}/)", env!("CARGO_PKG_VERSION"), args.port);
    if !args.no_qr {
        print_qr(&url);
    }
    if let (true, Some(dir)) = (args.wwhd_qr, &args.wwhd) {
        let mod_data = wwhd::port_paths(dir).0.parent().map(PathBuf::from).unwrap_or_default();
        match gameatlas_server::wwhd_qr::publish(&url, &mod_data) {
            Ok(name) => tracing::info!("in-game QR: {} in {}", name, mod_data.display()),
            Err(e) => tracing::warn!("in-game QR: {e:#}"),
        }
    }
    println!("Scan with your phone (same Wi-Fi). Ctrl+C stops.\n");

    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
