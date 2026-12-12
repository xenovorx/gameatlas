//! `config.toml`: one server for every game on this PC.
//!
//! ```toml
//! port = 8791            # optional; also bind, packs_dir, state_dir
//!
//! [[game]]
//! pack = "oot-longshot"
//! collector = "longshot"
//! socket = "/mnt/Data2/Games/Ports/Longshot/game"   # the game folder or the socket
//!
//! [[game]]
//! pack = "stellar-blade"
//! collector = "stellar-blade"
//! telemetry_file = "~/.../gameatlas-telemetry.json"
//! save_dir = "~/.../SaveGames/<Steam ID>"
//! # slot = 1
//!
//! [[game]]
//! pack = "wwhd"
//! collector = "wwhd"
//! port_dir = "~/Games/ZeldaWWHDRecomp"   # a portable port folder, or `live` + `save` (AppImage installs)
//! # qr = false                           # don't write the in-game QR (Phone Map QR mod)
//!
//! [[game]]
//! pack = "hollow-knight"
//! collector = "hollow-knight"
//! telemetry_file = "~/.local/share/gameatlas/telemetry/hollow-knight.json"   # written by the BepInEx mod
//! save_dir = "~/.../LocalLow/Team Cherry/Hollow Knight"                      # the userN.dat folder
//! # slot = 4                                                                 # else the game's, else the newest
//!
//! [[game]]
//! pack = "silksong"
//! collector = "silksong"
//! telemetry_file = "~/.local/share/gameatlas/telemetry/silksong.json"   # written by the BepInEx mod
//! save_dir = "~/.config/unity3d/Team Cherry/Hollow Knight Silksong/<Steam ID>"
//! ```
//!
//! `collector` is one of `longshot`, `stellar-blade`, `wwhd`, `hollow-knight`, `silksong`, `telemetry-file`, `mock` or `none` (just
//! the map). Every
//! collector runs all the time: one whose game is closed just waits. Paths may start with `~/`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

fn default_update_repo() -> String {
    "xenovorx/gameatlas".to_string()
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UpdateConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_update_repo")]
    pub repo: String,
    #[serde(default)]
    pub github_token: Option<String>,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { enabled: true, repo: default_update_repo(), github_token: None }
    }
}

impl UpdateConfig {
    /// Token from `config.toml`, else `GAMEATLAS_GITHUB_TOKEN` env var (empty strings ignored).
    pub fn effective_token(&self) -> Option<String> {
        self.github_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var("GAMEATLAS_GITHUB_TOKEN")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
    }
}

fn valid_repo_slug(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else { return false };
    let seg_ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && !s.contains("..")
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    !name.contains('/') && seg_ok(owner) && seg_ok(name)
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub port: Option<u16>,
    pub bind: Option<IpAddr>,
    pub packs_dir: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default, rename = "game")]
    pub games: Vec<GameConfig>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(try_from = "RawGame")]
pub struct GameConfig {
    /// The Map Pack's id; also the game's address (`/g/<pack>/`).
    pub pack: String,
    /// Load the pack from this folder instead of the packs folder.
    pub pack_path: Option<PathBuf>,
    pub collector: CollectorConfig,
}

/// A `[[game]]` table as written: `collector` may be left out (`none`), and a key the collector doesn't use is
/// refused (a typo would otherwise be ignored silently).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGame {
    pack: String,
    pack_path: Option<PathBuf>,
    collector: Option<String>,
    socket: Option<PathBuf>,
    telemetry_file: Option<PathBuf>,
    save_dir: Option<PathBuf>,
    slot: Option<u8>,
    port_dir: Option<PathBuf>,
    live: Option<PathBuf>,
    save: Option<PathBuf>,
    qr: Option<bool>,
}

impl TryFrom<RawGame> for GameConfig {
    type Error = String;

    fn try_from(r: RawGame) -> Result<Self, String> {
        let kind = r.collector.as_deref().unwrap_or("none");
        let need = |v: Option<PathBuf>, key: &str| v.ok_or_else(|| format!("game `{}`: collector `{kind}` needs `{key}`", r.pack));
        let collector = match kind {
            "none" => CollectorConfig::None,
            "mock" => CollectorConfig::Mock,
            "telemetry-file" => CollectorConfig::TelemetryFile { telemetry_file: need(r.telemetry_file.clone(), "telemetry_file")? },
            "longshot" => CollectorConfig::Longshot { socket: r.socket.clone() },
            "stellar-blade" => CollectorConfig::StellarBlade {
                telemetry_file: need(r.telemetry_file.clone(), "telemetry_file")?,
                save_dir: need(r.save_dir.clone(), "save_dir")?,
                slot: r.slot,
            },
            "hollow-knight" | "silksong" => CollectorConfig::TeamCherry {
                game: if kind == "silksong" { "silksong" } else { "hollow-knight" },
                telemetry_file: need(r.telemetry_file.clone(), "telemetry_file")?,
                save_dir: need(r.save_dir.clone(), "save_dir")?,
                slot: r.slot,
            },
            "wwhd" => {
                let (live, save) = match (&r.port_dir, &r.live, &r.save) {
                    (Some(dir), None, None) => gameatlas_core::wwhd::port_paths(dir),
                    (None, Some(l), Some(s)) => (l.clone(), s.clone()),
                    _ => return Err(format!("game `{}`: collector `wwhd` needs `port_dir`, or `live` and `save`", r.pack)),
                };
                CollectorConfig::Wwhd { live, save, slot: r.slot, qr: r.qr.unwrap_or(true) }
            }
            other => {
                return Err(format!(
                    "game `{}`: unknown collector `{other}` (longshot, stellar-blade, wwhd, hollow-knight, silksong, telemetry-file, mock, none)",
                    r.pack
                ));
            }
        };
        let used = |key: &str| match key {
            "socket" => matches!(collector, CollectorConfig::Longshot { .. }),
            "telemetry_file" => matches!(
                collector,
                CollectorConfig::TelemetryFile { .. } | CollectorConfig::StellarBlade { .. } | CollectorConfig::TeamCherry { .. }
            ),
            "slot" => matches!(collector, CollectorConfig::StellarBlade { .. } | CollectorConfig::Wwhd { .. } | CollectorConfig::TeamCherry { .. }),
            "port_dir" | "live" | "save" | "qr" => matches!(collector, CollectorConfig::Wwhd { .. }),
            _ => matches!(collector, CollectorConfig::StellarBlade { .. } | CollectorConfig::TeamCherry { .. }), // save_dir
        };
        for (key, given) in [
            ("socket", r.socket.is_some()),
            ("telemetry_file", r.telemetry_file.is_some()),
            ("save_dir", r.save_dir.is_some()),
            ("slot", r.slot.is_some()),
            ("port_dir", r.port_dir.is_some()),
            ("live", r.live.is_some()),
            ("save", r.save.is_some()),
            ("qr", r.qr.is_some()),
        ] {
            if given && !used(key) {
                return Err(format!("game `{}`: collector `{kind}` has no `{key}`", r.pack));
            }
        }
        Ok(Self { pack: r.pack, pack_path: r.pack_path, collector })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum CollectorConfig {
    /// No live data: the map, pins and hand ticks only.
    #[default]
    None,
    /// A fake player walking around the pack.
    Mock,
    /// A telemetry JSON file that a mod or script rewrites.
    TelemetryFile { telemetry_file: PathBuf },
    /// Longshot's control bridge: the game folder or the socket (default `./longshot.sock`).
    Longshot {
        socket: Option<PathBuf>,
    },
    /// Stellar Blade: the UE4SS mod's telemetry file and the save folder.
    StellarBlade {
        telemetry_file: PathBuf,
        save_dir: PathBuf,
        slot: Option<u8>,
    },
    /// The Wind Waker HD recomp: the Phone Map QR mod's `live.bin` and the save (`cking.sav`); `qr` also writes
    /// the in-game QR for this server's address.
    Wwhd { live: PathBuf, save: PathBuf, slot: Option<u8>, qr: bool },
    /// Hollow Knight or Silksong (`game`): the BepInEx mod's telemetry file and the save folder (`userN.dat`);
    /// the pack's `save_rules.toml` and `rooms.json` say how to read them.
    TeamCherry { game: &'static str, telemetry_file: PathBuf, save_dir: PathBuf, slot: Option<u8> },
}

impl CollectorConfig {
    pub fn name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Mock => "mock",
            Self::TelemetryFile { .. } => "telemetry-file",
            Self::Longshot { .. } => "longshot",
            Self::StellarBlade { .. } => "stellar-blade",
            Self::Wwhd { .. } => "wwhd",
            Self::TeamCherry { game, .. } => game,
        }
    }
}

/// A route-safe id: letters, digits, `-`, `_`, `.` (not starting with a dot).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let mut c: Config = toml::from_str(text)?;
        c.expand_paths();
        c.check()?;
        Ok(c)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    /// The default location: `$XDG_CONFIG_HOME/gameatlas/config.toml` (`~/.config/...`; `%APPDATA%` on Windows).
    pub fn default_path() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
            return Some(PathBuf::from(d).join("gameatlas/config.toml"));
        }
        if cfg!(windows) {
            return std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("gameatlas/config.toml"));
        }
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(if cfg!(target_os = "macos") {
            home.join("Library/Application Support/gameatlas/config.toml")
        } else {
            home.join(".config/gameatlas/config.toml")
        })
    }

    pub fn upsert_game(&mut self, game: GameConfig) {
        if let Some(existing) = self.games.iter_mut().find(|g| g.pack == game.pack) {
            *existing = game;
        } else {
            self.games.push(game);
        }
    }

    pub fn remove_game(&mut self, pack: &str) -> bool {
        let before = self.games.len();
        self.games.retain(|g| g.pack != pack);
        self.games.len() != before
    }

    pub fn to_toml(&self) -> Result<String> {
        self.check()?;
        let update = (self.update != UpdateConfig::default()).then(|| SerializedUpdate {
            enabled: self.update.enabled,
            repo: self.update.repo.clone(),
            github_token: self.update.github_token.clone(),
        });
        let games = self.games.iter().map(SerializedGame::from_game).collect();
        let doc = SerializedConfig {
            port: self.port,
            bind: self.bind,
            packs_dir: self.packs_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
            state_dir: self.state_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
            update,
            game: games,
        };
        toml::to_string_pretty(&doc).context("serializing config.toml")
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let content = self.to_toml()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        if path.is_file() {
            let bak = path.with_extension("toml.bak");
            if let Err(e) = std::fs::copy(path, &bak) {
                tracing::warn!("backing up {} to {}: {e}", path.display(), bak.display());
            }
        }
        let tmp = path.with_extension("toml.tmp");
        {
            let mut f = std::fs::File::create(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path).with_context(|| format!("saving {}", path.display()))?;
        Ok(())
    }

    fn check(&self) -> Result<()> {
        if !valid_repo_slug(&self.update.repo) {
            bail!("update.repo `{}`: expected `owner/repo`", self.update.repo);
        }
        let mut seen = std::collections::HashSet::new();
        for g in &self.games {
            if !valid_id(&g.pack) {
                bail!("game pack `{}`: use letters, digits, - _ . only", g.pack);
            }
            if !seen.insert(g.pack.as_str()) {
                bail!("game pack `{}` is listed twice", g.pack);
            }
            if let CollectorConfig::StellarBlade { slot: Some(s), .. } = g.collector
                && s > 99
            {
                bail!("game `{}`: slot must be 0-99", g.pack);
            }
            if let CollectorConfig::TeamCherry { slot: Some(s), .. } = g.collector
                && !(1..=4).contains(&s)
            {
                bail!("game `{}`: the save slot must be 1-4", g.pack);
            }
            if let CollectorConfig::Wwhd { slot: Some(s), .. } = g.collector
                && s > 2
            {
                bail!("game `{}`: the Wind Waker HD slot (Quest Log) must be 0-2", g.pack);
            }
        }
        Ok(())
    }

    fn expand_paths(&mut self) {
        for p in [&mut self.packs_dir, &mut self.state_dir].into_iter().flatten() {
            *p = expand_tilde(p);
        }
        for g in &mut self.games {
            if let Some(p) = &mut g.pack_path {
                *p = expand_tilde(p);
            }
            match &mut g.collector {
                CollectorConfig::TelemetryFile { telemetry_file } => *telemetry_file = expand_tilde(telemetry_file),
                CollectorConfig::Longshot { socket: Some(s) } => *s = expand_tilde(s),
                CollectorConfig::StellarBlade { telemetry_file, save_dir, .. } | CollectorConfig::TeamCherry { telemetry_file, save_dir, .. } => {
                    *telemetry_file = expand_tilde(telemetry_file);
                    *save_dir = expand_tilde(save_dir);
                }
                CollectorConfig::Wwhd { live, save, .. } => {
                    *live = expand_tilde(live);
                    *save = expand_tilde(save);
                }
                _ => {}
            }
        }
    }
}

#[derive(Serialize)]
struct SerializedConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bind: Option<IpAddr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    packs_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    update: Option<SerializedUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    game: Vec<SerializedGame>,
}

#[derive(Serialize)]
struct SerializedUpdate {
    enabled: bool,
    repo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    github_token: Option<String>,
}

#[derive(Serialize)]
struct SerializedGame {
    pack: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pack_path: Option<String>,
    collector: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    socket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    telemetry_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    save_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    live: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    save: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    qr: Option<bool>,
}

impl SerializedGame {
    fn from_game(g: &GameConfig) -> Self {
        let pstr = |p: &Path| p.to_string_lossy().into_owned();
        let mut out = Self {
            pack: g.pack.clone(),
            pack_path: g.pack_path.as_ref().map(|p| pstr(p)),
            collector: g.collector.name(),
            socket: None,
            telemetry_file: None,
            save_dir: None,
            slot: None,
            live: None,
            save: None,
            qr: None,
        };
        match &g.collector {
            CollectorConfig::None | CollectorConfig::Mock => {}
            CollectorConfig::TelemetryFile { telemetry_file } => {
                out.telemetry_file = Some(pstr(telemetry_file));
            }
            CollectorConfig::Longshot { socket } => {
                out.socket = socket.as_ref().map(|p| pstr(p));
            }
            CollectorConfig::StellarBlade { telemetry_file, save_dir, slot }
            | CollectorConfig::TeamCherry { telemetry_file, save_dir, slot, .. } => {
                out.telemetry_file = Some(pstr(telemetry_file));
                out.save_dir = Some(pstr(save_dir));
                out.slot = *slot;
            }
            CollectorConfig::Wwhd { live, save, slot, qr } => {
                out.live = Some(pstr(live));
                out.save = Some(pstr(save));
                out.slot = *slot;
                if !qr {
                    out.qr = Some(false);
                }
            }
        }
        out
    }
}

/// `~` or `~/x` → the home folder (`$HOME`, else `%USERPROFILE%`).
pub fn expand_tilde(p: &Path) -> PathBuf {
    let Ok(rest) = p.strip_prefix("~") else { return p.to_path_buf() };
    match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => PathBuf::from(home).join(rest),
        None => p.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_collector() {
        let c = Config::parse(
            r#"
            port = 8800
            bind = "127.0.0.1"
            packs_dir = "~/packs"

            [[game]]
            pack = "oot-longshot"
            collector = "longshot"
            socket = "/games/Longshot/game"

            [[game]]
            pack = "stellar-blade"
            collector = "stellar-blade"
            telemetry_file = "/t.json"
            save_dir = "/saves"
            slot = 3

            [[game]]
            pack = "demo"
            collector = "mock"

            [[game]]
            pack = "other"
            pack_path = "/somewhere/other"
            collector = "telemetry-file"
            telemetry_file = "/x.json"

            [[game]]
            pack = "browse"

            [[game]]
            pack = "wwhd"
            collector = "wwhd"
            port_dir = "/ports/ZeldaWWHDRecomp"
            slot = 1

            [[game]]
            pack = "wwhd-appimage"
            collector = "wwhd"
            live = "/cfg/live.bin"
            save = "/save/cking.sav"
            qr = false

            [[game]]
            pack = "hollow-knight"
            collector = "hollow-knight"
            telemetry_file = "/t/hollow-knight.json"
            save_dir = "/LocalLow/Team Cherry/Hollow Knight"
            slot = 4

            [[game]]
            pack = "silksong"
            collector = "silksong"
            telemetry_file = "~/t/silksong.json"
            save_dir = "/unity3d/Team Cherry/Hollow Knight Silksong/1"
            "#,
        )
        .unwrap();
        assert_eq!((c.port, c.bind.unwrap().to_string().as_str()), (Some(8800), "127.0.0.1"));
        assert!(!c.packs_dir.unwrap().starts_with("~"));
        let kinds: Vec<_> = c.games.iter().map(|g| g.collector.name()).collect();
        assert_eq!(kinds, ["longshot", "stellar-blade", "mock", "telemetry-file", "none", "wwhd", "wwhd", "hollow-knight", "silksong"]);
        assert_eq!(
            c.games[7].collector,
            CollectorConfig::TeamCherry {
                game: "hollow-knight",
                telemetry_file: "/t/hollow-knight.json".into(),
                save_dir: "/LocalLow/Team Cherry/Hollow Knight".into(),
                slot: Some(4)
            }
        );
        assert!(matches!(&c.games[8].collector, CollectorConfig::TeamCherry { game: "silksong", telemetry_file, slot: None, .. } if !telemetry_file.starts_with("~")));
        assert_eq!(c.games[0].collector, CollectorConfig::Longshot { socket: Some("/games/Longshot/game".into()) });
        assert!(matches!(c.games[1].collector, CollectorConfig::StellarBlade { slot: Some(3), .. }));
        assert_eq!(c.games[3].pack_path.as_deref(), Some(Path::new("/somewhere/other")));
        let (live, save) = gameatlas_core::wwhd::port_paths(Path::new("/ports/ZeldaWWHDRecomp"));
        assert_eq!(c.games[5].collector, CollectorConfig::Wwhd { live, save, slot: Some(1), qr: true });
        assert_eq!(
            c.games[6].collector,
            CollectorConfig::Wwhd { live: "/cfg/live.bin".into(), save: "/save/cking.sav".into(), slot: None, qr: false }
        );
    }

    #[test]
    fn refuses_mistakes() {
        for bad in [
            "[[game]]\npack = \"a\"\ncollector = \"nope\"",
            "[[game]]\npack = \"a\"\ncollector = \"stellar-blade\"\ntelemetry_file = \"/t\"", // no save_dir
            "[[game]]\npack = \"a\"\n[[game]]\npack = \"a\"",
            "[[game]]\npack = \"a\"\ncollector = \"mock\"\nsave_dir = \"/s\"", // not a mock setting
            "[[game]]\npack = \"a\"\nsokcet = \"/s\"",
            "[[game]]\npack = \"../x\"",
            "prot = 1",
            "[[game]]\npack = \"w\"\ncollector = \"wwhd\"", // no paths
            "[[game]]\npack = \"h\"\ncollector = \"hollow-knight\"\ntelemetry_file = \"/t\"", // no save_dir
            "[[game]]\npack = \"h\"\ncollector = \"hollow-knight\"\ntelemetry_file = \"/t\"\nsave_dir = \"/s\"\nslot = 5",
            "[[game]]\npack = \"h\"\ncollector = \"hollow-knight\"\ntelemetry_file = \"/t\"\nsave_dir = \"/s\"\nqr = true",
            "[[game]]\npack = \"s\"\ncollector = \"silksong\"\ntelemetry_file = \"/t\"", // no save_dir
            "[[game]]\npack = \"s\"\ncollector = \"silksong\"\ntelemetry_file = \"/t\"\nsave_dir = \"/s\"\nslot = 0",
            "[[game]]\npack = \"w\"\ncollector = \"wwhd\"\nport_dir = \"/p\"\nlive = \"/l\"", // both kinds
            "[[game]]\npack = \"w\"\ncollector = \"wwhd\"\nport_dir = \"/p\"\nslot = 3",
            "[[game]]\npack = \"a\"\ncollector = \"longshot\"\nqr = true",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
        assert!(Config::parse("").unwrap().games.is_empty());
        assert_eq!(Config::parse("").unwrap().update, UpdateConfig::default());
    }

    #[test]
    fn parses_and_checks_update_section() {
        let c = Config::parse(
            r#"
            [update]
            enabled = false
            repo = "someone/gameatlas-fork"
            github_token = "ghp_example"
            "#,
        )
        .unwrap();
        assert!(!c.update.enabled);
        assert_eq!(c.update.repo, "someone/gameatlas-fork");
        assert_eq!(c.update.effective_token().as_deref(), Some("ghp_example"));

        for bad in [
            "[update]\nunknown_key = 1",
            "[update]\nrepo = \"https://github.com/a/b\"",
            "[update]\nrepo = \"../bad\"",
            "[update]\nrepo = \"onlyone\"",
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_save_and_reload_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/config.toml");
        let mut c = Config {
            port: Some(8791),
            bind: Some("0.0.0.0".parse().unwrap()),
            packs_dir: Some(PathBuf::from("/tmp/packs")),
            state_dir: Some(PathBuf::from("/tmp/state")),
            update: UpdateConfig { enabled: false, repo: "someone/fork".into(), github_token: Some("tok_test".into()) },
            games: vec![
                GameConfig { pack: "oot-longshot".into(), pack_path: None, collector: CollectorConfig::Longshot { socket: Some("/games/Longshot/game".into()) } },
                GameConfig {
                    pack: "stellar-blade".into(),
                    pack_path: None,
                    collector: CollectorConfig::StellarBlade { telemetry_file: "/t/sb.json".into(), save_dir: "/s/sb".into(), slot: Some(2) },
                },
                GameConfig {
                    pack: "wwhd".into(),
                    pack_path: None,
                    collector: CollectorConfig::Wwhd { live: "/w/live.bin".into(), save: "/w/cking.sav".into(), slot: Some(1), qr: false },
                },
                GameConfig {
                    pack: "hollow-knight".into(),
                    pack_path: None,
                    collector: CollectorConfig::TeamCherry { game: "hollow-knight", telemetry_file: "/t/hk.json".into(), save_dir: "/s/hk".into(), slot: Some(4) },
                },
                GameConfig {
                    pack: "silksong".into(),
                    pack_path: None,
                    collector: CollectorConfig::TeamCherry { game: "silksong", telemetry_file: "/t/ss.json".into(), save_dir: "/s/ss".into(), slot: None },
                },
                GameConfig { pack: "custom".into(), pack_path: Some("/p/custom".into()), collector: CollectorConfig::TelemetryFile { telemetry_file: "/t/c.json".into() } },
                GameConfig { pack: "demo".into(), pack_path: None, collector: CollectorConfig::Mock },
                GameConfig { pack: "maponly".into(), pack_path: None, collector: CollectorConfig::None },
            ],
        };
        c.upsert_game(GameConfig { pack: "demo".into(), pack_path: None, collector: CollectorConfig::Mock });
        assert_eq!(c.games.len(), 8);
        c.save(&path).unwrap();
        let reloaded = Config::load(&path).unwrap();
        assert_eq!(reloaded, c);

        assert!(c.remove_game("maponly"));
        assert!(!c.remove_game("missing"));
        c.save(&path).unwrap();
        assert!(path.with_extension("toml.bak").is_file());
        let reloaded2 = Config::load(&path).unwrap();
        assert_eq!(reloaded2.games.len(), 7);
    }
}
