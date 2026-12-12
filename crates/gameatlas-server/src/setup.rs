//! Auto-detection, browser-driven Map Pack building, and `config.toml` setup.

use crate::config::{CollectorConfig, Config, GameConfig, expand_tilde};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

#[derive(Debug, Clone, Serialize)]
pub struct DetectedGame {
    pub id: &'static str,
    pub name: &'static str,
    pub configured: bool,
    pub has_pack: bool,
    pub detected: bool,
    pub ready_to_build: bool,
    pub game_path: String,
    pub game_path_label: &'static str,
    pub game_path_hint: &'static str,
    pub save_dir: String,
    pub save_dir_label: &'static str,
    pub telemetry_file: String,
    pub extra_path: String,
    pub extra_label: Option<&'static str>,
    pub extra_hint: Option<&'static str>,
    pub art_path: String,
    pub art_label: Option<&'static str>,
    pub lang: String,
    pub launch_option: Option<String>,
    pub mod_note: &'static str,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SetupJobStatus {
    pub state: &'static str,
    pub game: Option<String>,
    pub summary: Option<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub needs_restart: bool,
}

impl SetupJobStatus {
    fn idle() -> Self {
        Self { state: "idle", ..Default::default() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupOverview {
    pub config_path: String,
    pub packs_dir: String,
    pub games: Vec<DetectedGame>,
    pub job: SetupJobStatus,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetupBuildRequest {
    pub game: String,
    #[serde(default)]
    pub game_path: String,
    #[serde(default)]
    pub save_dir: String,
    #[serde(default)]
    pub telemetry_file: String,
    #[serde(default)]
    pub extra_path: String,
    #[serde(default)]
    pub art_path: String,
    #[serde(default)]
    pub lang: String,
    #[serde(default)]
    pub save_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetupRemoveRequest {
    pub game: String,
}

#[derive(Clone)]
pub struct SetupManager {
    inner: Arc<Inner>,
}

struct Inner {
    config_path: PathBuf,
    packs_dir: PathBuf,
    data_dir: PathBuf,
    status: RwLock<SetupJobStatus>,
    build_lock: Mutex<()>,
}

impl SetupManager {
    pub fn new(config_path: PathBuf, packs_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                config_path,
                packs_dir,
                data_dir,
                status: RwLock::new(SetupJobStatus::idle()),
                build_lock: Mutex::new(()),
            }),
        }
    }

    pub fn disabled(packs_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self::new(data_dir.join("config.toml"), packs_dir, data_dir)
    }

    pub async fn status(&self) -> SetupJobStatus {
        self.inner.status.read().await.clone()
    }

    pub fn overview_sync(&self) -> SetupOverview {
        let config = if self.inner.config_path.is_file() {
            Config::load(&self.inner.config_path).unwrap_or_default()
        } else {
            Config::default()
        };
        let games = detect_games(&config, &self.inner.packs_dir, &self.inner.data_dir);
        let job = self.inner.status.try_read().map(|g| g.clone()).unwrap_or_else(|_| SetupJobStatus::idle());
        SetupOverview {
            config_path: self.inner.config_path.display().to_string(),
            packs_dir: self.inner.packs_dir.display().to_string(),
            games,
            job,
        }
    }

    pub async fn overview(&self) -> SetupOverview {
        let config = if self.inner.config_path.is_file() {
            Config::load(&self.inner.config_path).unwrap_or_default()
        } else {
            Config::default()
        };
        let games = detect_games(&config, &self.inner.packs_dir, &self.inner.data_dir);
        let job = self.inner.status.read().await.clone();
        SetupOverview {
            config_path: self.inner.config_path.display().to_string(),
            packs_dir: self.inner.packs_dir.display().to_string(),
            games,
            job,
        }
    }

    pub async fn remove_game(&self, pack_id: &str) -> Result<SetupJobStatus> {
        let Ok(_guard) = self.inner.build_lock.try_lock() else {
            bail!("a map pack build is currently running");
        };
        if !matches!(pack_id, "oot-longshot" | "stellar-blade" | "wwhd" | "hollow-knight" | "silksong") {
            bail!("unsupported game `{pack_id}`");
        }
        let mut cfg = if self.inner.config_path.is_file() {
            Config::load(&self.inner.config_path)?
        } else {
            Config::default()
        };
        let removed = cfg.remove_game(pack_id);
        if removed {
            cfg.save(&self.inner.config_path)?;
        }
        let mut st = self.inner.status.write().await;
        st.state = "done";
        st.game = Some(pack_id.to_string());
        st.summary = Some(if removed {
            format!("Removed {pack_id} from config.toml (restart GameAtlas to apply).")
        } else {
            format!("{pack_id} was not in config.toml.")
        });
        st.warnings.clear();
        st.error = None;
        if removed {
            st.needs_restart = true;
        }
        Ok(st.clone())
    }

    pub async fn start_build(&self, req: SetupBuildRequest) -> Result<SetupJobStatus, (bool, String)> {
        let Ok(_guard) = self.inner.build_lock.try_lock() else {
            return Err((true, "A map pack build is already running.".into()));
        };
        let prepared = prepare_job(&req, &self.inner.packs_dir, &self.inner.data_dir)
            .map_err(|e| (false, format!("{e:#}")))?;

        let needs_restart_prev = self.inner.status.read().await.needs_restart;
        let building = SetupJobStatus {
            state: "building",
            game: Some(req.game.clone()),
            summary: Some(format!("Building {} map pack…", prepared.display_name)),
            warnings: Vec::new(),
            error: None,
            needs_restart: needs_restart_prev,
        };
        *self.inner.status.write().await = building.clone();

        let inner = self.inner.clone();
        tokio::spawn(async move {
            let _lock = inner.build_lock.lock().await;
            let game_id = req.game.clone();
            let config_path = inner.config_path.clone();
            let game_cfg = prepared.game_config.clone();
            let res = tokio::task::spawn_blocking(move || -> Result<(String, Vec<String>)> {
                let out = run_prepared(prepared)?;
                let mut cfg = if config_path.is_file() {
                    Config::load(&config_path)?
                } else {
                    Config::default()
                };
                cfg.upsert_game(game_cfg);
                cfg.save(&config_path)?;
                Ok(out)
            })
            .await;

            let mut st = inner.status.write().await;
            match res {
                Ok(Ok((summary, warnings))) => {
                    st.state = "done";
                    st.game = Some(game_id);
                    st.summary = Some(summary);
                    st.warnings = warnings;
                    st.error = None;
                    st.needs_restart = true;
                }
                Ok(Err(e)) => {
                    tracing::warn!("setup build failed for {game_id}: {e:#}");
                    st.state = "error";
                    st.game = Some(game_id);
                    st.summary = None;
                    st.warnings.clear();
                    st.error = Some(format!("{e:#}"));
                }
                Err(e) => {
                    tracing::warn!("setup build task panicked for {game_id}: {e:#}");
                    st.state = "error";
                    st.game = Some(game_id);
                    st.summary = None;
                    st.warnings.clear();
                    st.error = Some("Map pack build crashed unexpectedly.".to_string());
                }
            }
        });

        Ok(building)
    }
}

enum PreparedAction {
    Longshot { romfs: PathBuf, out: PathBuf },
    StellarBlade { paks: PathBuf, usmap: PathBuf, out: PathBuf, lang: String },
    Wwhd { game: PathBuf, locations: PathBuf, art: Option<PathBuf>, out: PathBuf },
    HollowKnight { data: PathBuf, out: PathBuf },
    Silksong { game: PathBuf, out: PathBuf },
    SaveOnly,
}

struct PreparedJob {
    display_name: &'static str,
    action: PreparedAction,
    game_config: GameConfig,
}

fn expand_input(raw: &str) -> PathBuf {
    expand_tilde(Path::new(raw.trim()))
}

fn default_telemetry(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("telemetry").join(format!("{name}.json"))
}

fn prepare_job(req: &SetupBuildRequest, packs_dir: &Path, data_dir: &Path) -> Result<PreparedJob> {
    let out = packs_dir.join(&req.game);
    if req.save_only && !out.join("manifest.json").is_file() {
        bail!("No existing map pack found at {}; build the map pack first.", out.display());
    }
    match req.game.as_str() {
        "oot-longshot" => {
            let given = expand_input(&req.game_path);
            if given.as_os_str().is_empty() {
                bail!("Enter Longshot's game folder (or romfs folder).");
            }
            let (socket_dir, romfs) = if given.file_name().and_then(|s| s.to_str()) == Some("romfs") {
                let parent = given.parent().context("romfs folder has no parent")?.to_path_buf();
                (parent, given)
            } else {
                (given.clone(), given.join("romfs"))
            };
            if !req.save_only && !romfs.is_dir() {
                bail!("Could not find Longshot romfs folder at {}", romfs.display());
            }
            Ok(PreparedJob {
                display_name: "Ocarina of Time (Longshot)",
                action: if req.save_only { PreparedAction::SaveOnly } else { PreparedAction::Longshot { romfs, out } },
                game_config: GameConfig {
                    pack: "oot-longshot".into(),
                    pack_path: None,
                    collector: CollectorConfig::Longshot { socket: Some(socket_dir) },
                },
            })
        }
        "stellar-blade" => {
            let paks = expand_input(&req.game_path);
            let usmap = expand_input(&req.extra_path);
            let save_dir = expand_input(&req.save_dir);
            let telemetry_file = if req.telemetry_file.trim().is_empty() {
                default_telemetry(data_dir, "stellar-blade")
            } else {
                expand_input(&req.telemetry_file)
            };
            if save_dir.as_os_str().is_empty() {
                bail!("Enter Stellar Blade's SaveGames folder.");
            }
            if !req.save_only {
                if !paks.is_dir() {
                    bail!("Could not find Stellar Blade Paks folder at {}", paks.display());
                }
                if !usmap.is_file() {
                    bail!("Could not find Mappings.usmap at {}", usmap.display());
                }
            }
            let lang = if req.lang.trim().is_empty() { "en".to_string() } else { req.lang.trim().to_string() };
            Ok(PreparedJob {
                display_name: "Stellar Blade",
                action: if req.save_only { PreparedAction::SaveOnly } else { PreparedAction::StellarBlade { paks, usmap, out, lang } },
                game_config: GameConfig {
                    pack: "stellar-blade".into(),
                    pack_path: None,
                    collector: CollectorConfig::StellarBlade { telemetry_file, save_dir, slot: None },
                },
            })
        }
        "wwhd" => {
            let game = expand_input(&req.game_path);
            let locations = expand_input(&req.extra_path);
            let art_raw = req.art_path.trim();
            let art = (!art_raw.is_empty()).then(|| expand_input(art_raw));
            let save_raw = expand_input(&req.save_dir);
            let save = if save_raw.is_dir() { save_raw.join("cking.sav") } else { save_raw };
            let live = if !req.telemetry_file.trim().is_empty() {
                expand_input(&req.telemetry_file)
            } else if game.join("ModManager").is_dir() {
                gameatlas_core::wwhd::port_paths(&game).0
            } else {
                default_wwhd_live_path()
            };
            let save = if save.as_os_str().is_empty() {
                if game.join("save").is_dir() {
                    gameatlas_core::wwhd::port_paths(&game).1
                } else {
                    default_wwhd_save_path()
                }
            } else {
                save
            };
            if !req.save_only {
                if !game.is_dir() {
                    bail!("Could not find Wind Waker HD folder at {}", game.display());
                }
                if !locations.is_file() {
                    bail!("Could not find location_data.yaml at {}", locations.display());
                }
                if let Some(a) = &art
                    && !a.is_dir()
                {
                    bail!("Art folder does not exist: {}", a.display());
                }
            }
            Ok(PreparedJob {
                display_name: "The Wind Waker HD",
                action: if req.save_only { PreparedAction::SaveOnly } else { PreparedAction::Wwhd { game, locations, art, out } },
                game_config: GameConfig {
                    pack: "wwhd".into(),
                    pack_path: None,
                    collector: CollectorConfig::Wwhd { live, save, slot: None, qr: true },
                },
            })
        }
        "hollow-knight" => {
            let data = expand_input(&req.game_path);
            let save_dir = expand_input(&req.save_dir);
            let telemetry_file = if req.telemetry_file.trim().is_empty() {
                default_telemetry(data_dir, "hollow-knight")
            } else {
                expand_input(&req.telemetry_file)
            };
            if save_dir.as_os_str().is_empty() {
                bail!("Enter Hollow Knight's save folder.");
            }
            if !req.save_only && !data.is_dir() {
                bail!("Could not find hollow_knight_Data folder at {}", data.display());
            }
            Ok(PreparedJob {
                display_name: "Hollow Knight",
                action: if req.save_only { PreparedAction::SaveOnly } else { PreparedAction::HollowKnight { data, out } },
                game_config: GameConfig {
                    pack: "hollow-knight".into(),
                    pack_path: None,
                    collector: CollectorConfig::TeamCherry { game: "hollow-knight", telemetry_file, save_dir, slot: None },
                },
            })
        }
        "silksong" => {
            let game = expand_input(&req.game_path);
            let save_dir = expand_input(&req.save_dir);
            let telemetry_file = if req.telemetry_file.trim().is_empty() {
                default_telemetry(data_dir, "silksong")
            } else {
                expand_input(&req.telemetry_file)
            };
            if save_dir.as_os_str().is_empty() {
                bail!("Enter Silksong's save folder.");
            }
            if !req.save_only && gameatlas_pack_silksong::bundles::find_aa(&game).is_err() {
                bail!("Could not find Silksong assets in {}", game.display());
            }
            Ok(PreparedJob {
                display_name: "Hollow Knight: Silksong",
                action: if req.save_only { PreparedAction::SaveOnly } else { PreparedAction::Silksong { game, out } },
                game_config: GameConfig {
                    pack: "silksong".into(),
                    pack_path: None,
                    collector: CollectorConfig::TeamCherry { game: "silksong", telemetry_file, save_dir, slot: None },
                },
            })
        }
        other => bail!("unsupported game `{other}`"),
    }
}

fn run_prepared(job: PreparedJob) -> Result<(String, Vec<String>)> {
    match job.action {
        PreparedAction::SaveOnly => Ok((format!("Saved {} settings to config.toml.", job.display_name), Vec::new())),
        PreparedAction::Longshot { romfs, out } => {
            let s = gameatlas_pack_oot_longshot::build::build(
                &romfs,
                &out,
                &gameatlas_pack_oot_longshot::build::Options { only: Vec::new(), keep_images: false },
            )?;
            let summary = format!(
                "Built Longshot pack: {} scenes, {} map layers, {} markers, {} tracked flags.",
                s.scenes, s.layers, s.markers, s.flags
            );
            Ok((summary, s.skipped))
        }
        PreparedAction::StellarBlade { paks, usmap, out, lang } => {
            let s = gameatlas_pack_stellar_blade::build::build(&gameatlas_pack_stellar_blade::build::Options {
                paks,
                usmap,
                out,
                lang,
            })?;
            let summary = format!(
                "Built Stellar Blade pack: {} scenes, {} map layers, {} markers.",
                s.scenes, s.layers, s.markers
            );
            Ok((summary, s.warnings))
        }
        PreparedAction::Wwhd { game, locations, art, out } => {
            let s = gameatlas_pack_wwhd::build::build(&gameatlas_pack_wwhd::build::Options {
                game,
                locations,
                art,
                out,
            })?;
            let summary = format!(
                "Built Wind Waker HD pack: {} markers, {} scenes, {} map layers.",
                s.markers, s.scenes, s.layers
            );
            Ok((summary, s.warnings))
        }
        PreparedAction::HollowKnight { data, out } => {
            let s = gameatlas_pack_hollow_knight::build::build(&gameatlas_pack_hollow_knight::build::Options {
                data,
                out,
                px: 100.0,
                geo_rocks: false,
            })?;
            let summary = format!(
                "Built Hollow Knight pack: {} rooms, {} markers, {} icons.",
                s.rooms, s.markers, s.icons
            );
            Ok((summary, s.warnings))
        }
        PreparedAction::Silksong { game, out } => {
            let s = gameatlas_pack_silksong::build::build(&gameatlas_pack_silksong::build::Options {
                game,
                out,
                px: 100.0,
            })?;
            let summary = format!(
                "Built Silksong pack: {} scenes, {} rooms, {} markers, {} icons.",
                s.scenes, s.rooms, s.markers, s.icons
            );
            Ok((summary, s.warnings))
        }
    }
}

/// Extract library `"path"` values from Steam's `libraryfolders.vdf`.
pub fn parse_library_folders(vdf: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in vdf.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("\"path\"") else { continue };
        let rest = rest.trim();
        if let Some(inner) = rest.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            let unescaped = inner.replace("\\\\", "\\");
            if !unescaped.is_empty() {
                out.push(PathBuf::from(unescaped));
            }
        }
    }
    out
}

/// Return existing `<steam_library>/steamapps` folders on this machine.
pub fn discover_steam_libraries() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if cfg!(target_os = "macos") {
            roots.push(home.join("Library/Application Support/Steam"));
        } else {
            roots.push(home.join(".local/share/Steam"));
            roots.push(home.join(".steam/steam"));
            roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
        }
    }
    if cfg!(windows) {
        if let Some(pf) = std::env::var_os("PROGRAMFILES(X86)") {
            roots.push(PathBuf::from(pf).join("Steam"));
        }
        if let Some(pf) = std::env::var_os("PROGRAMFILES") {
            roots.push(PathBuf::from(pf).join("Steam"));
        }
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        roots.push(PathBuf::from(r"C:\Program Files\Steam"));
    }

    let mut steamapps = Vec::new();
    let mut push_lib = |root: PathBuf| {
        let sa = root.join("steamapps");
        if sa.is_dir() && !steamapps.contains(&sa) {
            steamapps.push(sa);
        }
    };
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let vdf = root.join("steamapps/libraryfolders.vdf");
        push_lib(root);
        if let Ok(text) = std::fs::read_to_string(vdf) {
            for extra in parse_library_folders(&text) {
                push_lib(extra);
            }
        }
    }
    steamapps
}

fn first_existing_dir(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_dir()).cloned()
}

fn newest_team_cherry_slot_dir(base: &Path) -> Option<PathBuf> {
    let Ok(rd) = std::fs::read_dir(base) else { return None };
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if let Ok(inner) = std::fs::read_dir(&p) {
            for f in inner.flatten() {
                let fp = f.path();
                let name = fp.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name.starts_with("user") && name.ends_with(".dat") && !name.contains('_')
                    && let Ok(mtime) = f.metadata().and_then(|m| m.modified())
                    && best.as_ref().is_none_or(|(t, _)| mtime > *t)
                {
                    best = Some((mtime, p.clone()));
                }
            }
        }
    }
    best.map(|(_, p)| p).or_else(|| first_existing_dir(&[base.to_path_buf()]))
}

fn first_subdir(base: &Path) -> Option<PathBuf> {
    std::fs::read_dir(base)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
}

fn default_wwhd_live_path() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("wwhd/ModManager/Data/wwhd-phone-map/live.bin");
    }
    if cfg!(windows)
        && let Some(d) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(d).join("wwhd/ModManager/Data/wwhd-phone-map/live.bin");
    }
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        return h.join(".config/wwhd/ModManager/Data/wwhd-phone-map/live.bin");
    }
    PathBuf::from("live.bin")
}

fn default_wwhd_save_path() -> PathBuf {
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("wwhd/save/user/cking.sav");
    }
    if cfg!(windows)
        && let Some(d) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(d).join("wwhd/save/user/cking.sav");
    }
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        return h.join(".local/share/wwhd/save/user/cking.sav");
    }
    PathBuf::from("cking.sav")
}

pub fn detect_games(config: &Config, packs_dir: &Path, data_dir: &Path) -> Vec<DetectedGame> {
    let steam = discover_steam_libraries();
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let configured = |id: &str| config.games.iter().find(|g| g.pack == id);
    let has_pack = |id: &str| packs_dir.join(id).join("manifest.json").is_file();
    let pstr = |p: &Path| p.display().to_string();

    let mut out = Vec::new();

    // 1) Longshot
    {
        let cfg = configured("oot-longshot");
        let cfg_sock = cfg.and_then(|g| match &g.collector {
            CollectorConfig::Longshot { socket } => socket.clone(),
            _ => None,
        });
        let detected_dir = cfg_sock.filter(|p| p.join("romfs").is_dir() || p.is_dir()).or_else(|| {
            let mut tries = vec![
                PathBuf::from("/mnt/Data2/Games/Ports/Longshot/game"),
                PathBuf::from("/mnt/Data/Games/Ports/Longshot/game"),
            ];
            if let Some(h) = &home {
                tries.push(h.join("Games/Ports/Longshot/game"));
                tries.push(h.join("Games/Longshot/game"));
                tries.push(h.join("Longshot/game"));
            }
            tries.into_iter().find(|p| p.join("romfs").is_dir())
        });
        let detected = detected_dir.is_some();
        let game_path = detected_dir.as_ref().map(|p| pstr(p)).unwrap_or_default();
        let sock_example = detected_dir
            .as_ref()
            .map(|p| pstr(&p.join("longshot.sock")))
            .unwrap_or_else(|| "/path/to/Longshot/game/longshot.sock".into());
        out.push(DetectedGame {
            id: "oot-longshot",
            name: "Ocarina of Time (Longshot)",
            configured: cfg.is_some(),
            has_pack: has_pack("oot-longshot"),
            detected,
            ready_to_build: detected_dir.as_ref().is_some_and(|p| p.join("romfs").is_dir() || p.is_dir()),
            game_path,
            game_path_label: "Longshot game folder (holding romfs/)",
            game_path_hint: "Folder with `romfs/` inside it (or the `romfs` folder itself).",
            save_dir: String::new(),
            save_dir_label: "",
            telemetry_file: String::new(),
            extra_path: String::new(),
            extra_label: None,
            extra_hint: None,
            art_path: String::new(),
            art_label: None,
            lang: String::new(),
            launch_option: Some(format!("HOS_CONTROL={sock_example} %command%")),
            mod_note: "No mod needed: Longshot has a built-in bridge. Set HOS_CONTROL in Steam launch options (Longshot 4) or longshot_env.txt (Longshot 3).",
        });
    }

    // 2) Hollow Knight
    {
        let cfg = configured("hollow-knight");
        let (cfg_tel, cfg_save) = match cfg.map(|g| &g.collector) {
            Some(CollectorConfig::TeamCherry { telemetry_file, save_dir, .. }) => (Some(telemetry_file.clone()), Some(save_dir.clone())),
            _ => (None, None),
        };
        let hk_data = steam
            .iter()
            .flat_map(|sa| {
                [
                    sa.join("common/Hollow Knight/hollow_knight_Data"),
                    sa.join("common/Hollow Knight/Hollow Knight.app/Contents/Resources/Data"),
                ]
            })
            .find(|p| p.join("resources.assets").is_file() || p.is_dir());
        let hk_save = cfg_save.or_else(|| {
            let mut tries: Vec<PathBuf> = steam
                .iter()
                .map(|sa| sa.join("compatdata/367520/pfx/drive_c/users/steamuser/AppData/LocalLow/Team Cherry/Hollow Knight"))
                .collect();
            if let Some(h) = &home {
                tries.push(h.join(".config/unity3d/Team Cherry/Hollow Knight"));
                tries.push(h.join("Library/Application Support/unity.Team Cherry.Hollow Knight"));
                tries.push(h.join("AppData/LocalLow/Team Cherry/Hollow Knight"));
            }
            first_existing_dir(&tries)
        });
        let tel = cfg_tel.unwrap_or_else(|| default_telemetry(data_dir, "hollow-knight"));
        let detected = hk_data.is_some();
        let ready = hk_data.is_some() && hk_save.is_some();
        out.push(DetectedGame {
            id: "hollow-knight",
            name: "Hollow Knight",
            configured: cfg.is_some(),
            has_pack: has_pack("hollow-knight"),
            detected,
            ready_to_build: ready,
            game_path: hk_data.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            game_path_label: "hollow_knight_Data folder",
            game_path_hint: "Inside Steam's `common/Hollow Knight/hollow_knight_Data`.",
            save_dir: hk_save.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            save_dir_label: "Save folder (holding user1.dat..user4.dat)",
            telemetry_file: pstr(&tel),
            extra_path: String::new(),
            extra_label: None,
            extra_hint: None,
            art_path: String::new(),
            art_label: None,
            lang: String::new(),
            launch_option: if cfg!(target_os = "linux") {
                Some("WINEDLLOVERRIDES=\"winhttp=n,b\" %command%".into())
            } else {
                None
            },
            mod_note: "Collectibles tick from your save automatically. For live player position, install BepInEx 5 + the GameAtlasTelemetry plugin.",
        });
    }

    // 3) Silksong
    {
        let cfg = configured("silksong");
        let (cfg_tel, cfg_save) = match cfg.map(|g| &g.collector) {
            Some(CollectorConfig::TeamCherry { telemetry_file, save_dir, .. }) => (Some(telemetry_file.clone()), Some(save_dir.clone())),
            _ => (None, None),
        };
        let ss_game = steam
            .iter()
            .map(|sa| sa.join("common/Hollow Knight Silksong"))
            .find(|p| gameatlas_pack_silksong::bundles::find_aa(p).is_ok());
        let ss_save = cfg_save.or_else(|| {
            let mut bases: Vec<PathBuf> = steam
                .iter()
                .map(|sa| sa.join("compatdata/1030300/pfx/drive_c/users/steamuser/AppData/LocalLow/Team Cherry/Hollow Knight Silksong"))
                .collect();
            if let Some(h) = &home {
                bases.push(h.join(".config/unity3d/Team Cherry/Hollow Knight Silksong"));
                bases.push(h.join("Library/Application Support/unity.Team Cherry.Hollow Knight Silksong"));
                bases.push(h.join("AppData/LocalLow/Team Cherry/Hollow Knight Silksong"));
            }
            bases.iter().find_map(|b| newest_team_cherry_slot_dir(b))
        });
        let tel = cfg_tel.unwrap_or_else(|| default_telemetry(data_dir, "silksong"));
        let detected = ss_game.is_some();
        let ready = ss_game.is_some() && ss_save.is_some();
        out.push(DetectedGame {
            id: "silksong",
            name: "Hollow Knight: Silksong",
            configured: cfg.is_some(),
            has_pack: has_pack("silksong"),
            detected,
            ready_to_build: ready,
            game_path: ss_game.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            game_path_label: "Hollow Knight Silksong folder",
            game_path_hint: "Inside Steam's `common/Hollow Knight Silksong`.",
            save_dir: ss_save.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            save_dir_label: "Save folder (holding user1.dat)",
            telemetry_file: pstr(&tel),
            extra_path: String::new(),
            extra_label: None,
            extra_hint: None,
            art_path: String::new(),
            art_label: None,
            lang: String::new(),
            launch_option: if cfg!(windows) { None } else { Some("./run_bepinex.sh %command%".into()) },
            mod_note: "Collectibles tick from your save automatically. For live player position, install BepInEx 5 + the Silksong GameAtlasTelemetry plugin.",
        });
    }

    // 4) Stellar Blade
    {
        let cfg = configured("stellar-blade");
        let (cfg_tel, cfg_save) = match cfg.map(|g| &g.collector) {
            Some(CollectorConfig::StellarBlade { telemetry_file, save_dir, .. }) => (Some(telemetry_file.clone()), Some(save_dir.clone())),
            _ => (None, None),
        };
        let sb_root = steam
            .iter()
            .map(|sa| sa.join("common/StellarBlade"))
            .find(|p| p.join("SB/Content/Paks").is_dir());
        let sb_paks = sb_root.as_ref().map(|p| p.join("SB/Content/Paks"));
        let sb_usmap = sb_root
            .as_ref()
            .map(|p| p.join("SB/Binaries/Win64/ue4ss/Mappings.usmap"))
            .filter(|p| p.is_file());
        let sb_save = cfg_save.or_else(|| {
            let mut bases: Vec<PathBuf> = steam
                .iter()
                .map(|sa| sa.join("compatdata/3489700/pfx/drive_c/users/steamuser/AppData/Local/SB/Saved/SaveGames"))
                .collect();
            if let Some(d) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                bases.push(d.join("SB/Saved/SaveGames"));
            }
            if let Some(h) = &home {
                bases.push(h.join("AppData/Local/SB/Saved/SaveGames"));
            }
            bases.iter().find_map(|b| first_subdir(b))
        });
        let tel = cfg_tel.unwrap_or_else(|| default_telemetry(data_dir, "stellar-blade"));
        let detected = sb_paks.is_some();
        let ready = sb_paks.is_some() && sb_usmap.is_some() && sb_save.is_some();
        out.push(DetectedGame {
            id: "stellar-blade",
            name: "Stellar Blade",
            configured: cfg.is_some(),
            has_pack: has_pack("stellar-blade"),
            detected,
            ready_to_build: ready,
            game_path: sb_paks.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            game_path_label: "SB/Content/Paks folder",
            game_path_hint: "Inside Steam's `common/StellarBlade/SB/Content/Paks`.",
            save_dir: sb_save.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            save_dir_label: "SaveGames/<Steam ID> folder",
            telemetry_file: pstr(&tel),
            extra_path: sb_usmap.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            extra_label: Some("Mappings.usmap file (from UE4SS)"),
            extra_hint: Some("Dumped from the running game via UE4SS (`SB/Binaries/Win64/ue4ss/Mappings.usmap`)."),
            art_path: String::new(),
            art_label: None,
            lang: "en".into(),
            launch_option: None,
            mod_note: "Needs the UE4SS GameAtlasTelemetry Lua mod in `SB/Binaries/Win64/ue4ss/Mods/` to dump Mappings.usmap and send live coordinates.",
        });
    }

    // 5) The Wind Waker HD
    {
        let cfg = configured("wwhd");
        let (cfg_live, cfg_save) = match cfg.map(|g| &g.collector) {
            Some(CollectorConfig::Wwhd { live, save, .. }) => (Some(live.clone()), Some(save.clone())),
            _ => (None, None),
        };
        let wwhd_game = {
            let mut tries = Vec::new();
            if let Some(h) = &home {
                tries.push(h.join("Games/Ports/TheLegendOfZeldaTheWindWakerHD-ZeldaWWHDRecomp"));
                tries.push(h.join("Games/ZeldaWWHDRecomp"));
                tries.push(h.join(".local/share/wwhd"));
            }
            first_existing_dir(&tries)
        };
        let wwhd_save = cfg_save.or_else(|| {
            let mut tries = vec![default_wwhd_save_path()];
            if let Some(g) = &wwhd_game {
                tries.push(gameatlas_core::wwhd::port_paths(g).1);
            }
            tries.into_iter().find(|p| p.is_file())
        });
        let wwhd_live = cfg_live.unwrap_or_else(|| {
            if let Some(g) = &wwhd_game
                && g.join("ModManager").is_dir()
            {
                return gameatlas_core::wwhd::port_paths(g).0;
            }
            default_wwhd_live_path()
        });
        let wwhd_art = home
            .as_ref()
            .map(|h| h.join(".local/share/wwhd-phone-map"))
            .filter(|p| p.join("islands.json").is_file());
        let detected = wwhd_game.is_some() || wwhd_save.is_some();
        out.push(DetectedGame {
            id: "wwhd",
            name: "The Wind Waker HD",
            configured: cfg.is_some(),
            has_pack: has_pack("wwhd"),
            detected,
            ready_to_build: false,
            game_path: wwhd_game.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            game_path_label: "Port or game folder",
            game_path_hint: "Folder containing `content/Common/Stage` (or the portable recomp folder).",
            save_dir: wwhd_save.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            save_dir_label: "Save file (`cking.sav`)",
            telemetry_file: pstr(&wwhd_live),
            extra_path: String::new(),
            extra_label: Some("location_data.yaml (TWWHD Randomizer, MIT)"),
            extra_hint: Some("Download `logic/data/location_data.yaml` from SuperDude88/TWWHD-Randomizer."),
            art_path: wwhd_art.as_ref().map(|p| pstr(p)).unwrap_or_default(),
            art_label: Some("Island/area art folder (optional, from wwhd-phone-map)"),
            lang: String::new(),
            launch_option: None,
            mod_note: "Install the Phone Map QR mod in the port's Mod Manager so live Link position and Start menu QR point here.",
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_libraryfolders_vdf() {
        let sample = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/home/player/.local/share/Steam"
		"label"		""
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
		"label"		"Games"
	}
}
"#;
        assert_eq!(
            parse_library_folders(sample),
            vec![PathBuf::from("/home/player/.local/share/Steam"), PathBuf::from(r"D:\SteamLibrary")]
        );
    }

    #[test]
    fn overview_reports_all_five_games_without_crashing() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = SetupManager::new(dir.path().join("config.toml"), dir.path().join("packs"), dir.path().join("data"));
        let ov = mgr.overview_sync();
        assert_eq!(ov.games.len(), 5);
        assert_eq!(ov.job.state, "idle");
    }
}
