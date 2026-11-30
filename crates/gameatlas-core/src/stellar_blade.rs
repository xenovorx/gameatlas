//! Stellar Blade: one collector that merges the UE4SS mod's live telemetry file with the save folder.
//!
//! The hub keeps a single frame, so both sources go through this one task. The live file gives the
//! position; the save folder gives the save slot (`session.profile_slot`), taken from the newest
//! `StellarBladeSaveNN.sav`. Until the mod has written anything, the slot alone is published, stamped
//! with the save's time so the UI doesn't call it live.

use crate::collector::{Collector, modified, read_frame, watch_file};
use crate::Hub;
use anyhow::Result;
use gameatlas_protocol::{PROTOCOL_VERSION, Progress, Session, Source, TelemetryFrame};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const GAME_ID: &str = "stellar-blade";

pub struct StellarBladeCollector {
    telemetry: PathBuf,
    save_dir: PathBuf,
    /// Use this slot instead of the newest save's.
    slot: Option<u8>,
    /// How often the save folder is looked at (and the telemetry file, if no change event came).
    pub poll: Duration,
}

impl StellarBladeCollector {
    pub fn new(telemetry: impl Into<PathBuf>, save_dir: impl Into<PathBuf>, slot: Option<u8>) -> Self {
        Self { telemetry: telemetry.into(), save_dir: save_dir.into(), slot, poll: Duration::from_secs(2) }
    }

    /// The slot to show and the time of its save (`None` if there is no such file).
    fn current_slot(&self) -> (Option<String>, Option<SystemTime>) {
        match self.slot {
            Some(n) => {
                let slot = format!("{n:02}");
                let time = modified(&self.save_dir.join(format!("StellarBladeSave{slot}.sav")));
                (Some(slot), time)
            }
            None => match newest_save(&self.save_dir) {
                Some((slot, time)) => (Some(slot), Some(time)),
                None => (None, None),
            },
        }
    }
}

/// `StellarBladeSave07.sav` -> `07`. Settings, `*_Old.sav` and other files are not slots.
fn slot_of(file_name: &str) -> Option<&str> {
    let n = file_name.strip_prefix("StellarBladeSave")?.strip_suffix(".sav")?;
    (n.len() == 2 && n.bytes().all(|b| b.is_ascii_digit())).then_some(n)
}

/// The most recently written save slot in the folder (subfolders such as `Backup/` are ignored).
pub fn newest_save(dir: &Path) -> Option<(String, SystemTime)> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let slot = slot_of(name.to_str()?)?.to_string();
            let meta = std::fs::metadata(e.path()).ok().filter(|m| m.is_file())?;
            Some((slot, meta.modified().ok()?))
        })
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
}

/// The frame to publish: the last live one (if any) with the save slot filled in.
fn merge(live: Option<&TelemetryFrame>, slot: Option<String>, save_time: Option<SystemTime>) -> Option<TelemetryFrame> {
    let mut frame = match live {
        Some(f) => f.clone(),
        None => {
            slot.as_ref()?;
            TelemetryFrame {
                v: PROTOCOL_VERSION,
                game_id: GAME_ID.into(),
                source: Source::SaveWatcher,
                // Never 0: that means "no timestamp", which the UI treats as just sampled.
                ts_ms: save_time
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(1, |d| (d.as_millis() as u64).max(1)),
                session: Session::default(),
                location: None,
                context: BTreeMap::new(),
                progress: Progress::default(),
            }
        }
    };
    frame.game_id = GAME_ID.into();
    frame.session.profile_slot = slot;
    Some(frame)
}

impl Collector for StellarBladeCollector {
    fn name(&self) -> &'static str {
        "stellar-blade"
    }

    async fn run(self, hub: Hub) -> Result<()> {
        let (_watcher, mut rx) = watch_file(&self.telemetry)?;
        if !self.save_dir.is_dir() {
            // Not created: it belongs to the game. The poll picks it up when it appears.
            tracing::warn!("no save folder yet at {}", self.save_dir.display());
        }
        let mut live: Option<TelemetryFrame> = None;
        let mut seen_mtime = None;
        let mut slot = (None, None);
        let mut poll = tokio::time::interval(self.poll);
        loop {
            // Whether the telemetry file or the save slot may have changed.
            let (read_live, check_slot) = tokio::select! {
                got = rx.recv() => {
                    if got.is_none() { return Ok(()); }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    while rx.try_recv().is_ok() {}
                    (true, false)
                }
                _ = poll.tick() => {
                    let m = modified(&self.telemetry);
                    (m.is_some() && m != seen_mtime, true)
                }
            };
            let mut changed = false;
            // The slot first, so the very first live frame already carries it.
            if check_slot || slot.0.is_none() {
                let next = self.current_slot();
                if next.0 != slot.0 {
                    tracing::info!("save slot {}", next.0.as_deref().unwrap_or("unknown"));
                    changed = true;
                }
                slot = next;
            }
            if read_live || (live.is_none() && self.telemetry.is_file()) {
                seen_mtime = modified(&self.telemetry);
                match read_frame(&self.telemetry) {
                    Ok(f) => {
                        live = Some(f);
                        changed = true;
                    }
                    Err(e) => tracing::debug!("{e:#}"),
                }
            }
            if changed && let Some(frame) = merge(live.as_ref(), slot.0.clone(), slot.1) {
                hub.publish(frame);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn_collector;
    use gameatlas_protocol::WaypointState;

    /// A synthetic save file written `secs` after the Unix epoch.
    fn save(dir: &Path, name: &str, secs: u64) {
        let f = std::fs::File::create(dir.join(name)).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }

    #[test]
    fn newest_save_ignores_settings_backups_and_old_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(newest_save(dir.path()).is_none());
        save(dir.path(), "StellarBladeSave00.sav", 100);
        save(dir.path(), "StellarBladeSave01.sav", 200);
        save(dir.path(), "StellarBladeSetting.sav", 900);
        save(dir.path(), "StellarBladeSave00_Old.sav", 900);
        save(dir.path(), "StellarBladeSave2.sav", 900);
        std::fs::create_dir(dir.path().join("Backup")).unwrap();
        save(&dir.path().join("Backup"), "StellarBladeSave07.sav", 900);
        std::fs::create_dir(dir.path().join("StellarBladeSave09.sav")).unwrap();
        assert_eq!(newest_save(dir.path()).unwrap().0, "01");
        save(dir.path(), "StellarBladeSave00.sav", 300);
        assert_eq!(newest_save(dir.path()).unwrap().0, "00");
    }

    async fn next(rx: &mut tokio::sync::watch::Receiver<Option<TelemetryFrame>>, want: impl Fn(&TelemetryFrame) -> bool) -> TelemetryFrame {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(f) = rx.borrow_and_update().clone()
                    && want(&f)
                {
                    return f;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("frame")
    }

    #[tokio::test]
    async fn merges_live_file_and_save_slot() {
        let dir = tempfile::tempdir().unwrap();
        let saves = dir.path().join("saves");
        let telemetry = dir.path().join("telemetry/stellar-blade.json");
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let mut collector = StellarBladeCollector::new(&telemetry, &saves, None);
        collector.poll = Duration::from_millis(50);
        let task = spawn_collector(collector, hub.clone());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(hub.latest().is_none(), "nothing known yet");
        assert!(!saves.exists(), "the game's folder is not created");

        // Save folder only: the slot, stamped with the save's time.
        std::fs::create_dir(&saves).unwrap();
        save(&saves, "StellarBladeSave01.sav", 1000);
        let f = next(&mut rx, |f| f.session.profile_slot.as_deref() == Some("01")).await;
        assert_eq!((f.game_id.as_str(), f.source, f.ts_ms), (GAME_ID, Source::SaveWatcher, 1_000_000));
        assert!(f.location.is_none());

        // The mod writes: position plus the slot.
        let live = r#"{"game_id":"stellar-blade","source":"file","ts_ms":5000,
            "location":{"scene_id":"E03_WasteLand_P","coords":[1,2,3],"heading_deg":90}}"#;
        std::fs::write(&telemetry, live).unwrap();
        let f = next(&mut rx, |f| f.location.is_some()).await;
        assert_eq!((f.session.profile_slot.as_deref(), f.ts_ms), (Some("01"), 5000));

        // Another slot is saved: the position stays.
        save(&saves, "StellarBladeSave00.sav", 2000);
        let f = next(&mut rx, |f| f.session.profile_slot.as_deref() == Some("00")).await;
        assert_eq!(f.location.unwrap().coords, [1.0, 2.0, 3.0]);
        task.abort();
    }

    #[tokio::test]
    async fn slot_override_wins_from_the_first_frame() {
        let dir = tempfile::tempdir().unwrap();
        let telemetry = dir.path().join("t.json");
        save(dir.path(), "StellarBladeSave01.sav", 1000);
        std::fs::write(&telemetry, r#"{"game_id":"stellar-blade","ts_ms":7}"#).unwrap();
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let task = spawn_collector(StellarBladeCollector::new(&telemetry, dir.path(), Some(3)), hub.clone());
        let f = next(&mut rx, |_| true).await;
        assert_eq!((f.session.profile_slot.as_deref(), f.ts_ms, f.source), (Some("03"), 7, Source::File));
        task.abort();
    }
}
