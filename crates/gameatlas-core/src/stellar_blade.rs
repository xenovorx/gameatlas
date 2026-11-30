//! Stellar Blade: one collector that merges the UE4SS mod's live telemetry file with the save folder.
//!
//! The hub keeps a single frame, so both sources go through this one task. The live file gives the
//! position; the save folder gives the save slot (`session.profile_slot`), taken from the newest
//! `StellarBladeSaveNN.sav`, and what is done in that save (`progress.flags_set`, see
//! [`crate::stellar_blade_save`]). When the mod isn't writing (the game is closed) the position is the
//! save's last camp, stamped with the save's time so the UI doesn't call it live.

use crate::collector::{Collector, modified, read_frame, watch_file};
use crate::stellar_blade_save::{SaveData, SaveRules, read_save};
use crate::{Hub, now_ms};
use anyhow::Result;
use gameatlas_protocol::{Location, PROTOCOL_VERSION, Progress, Session, Source, TelemetryFrame};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const GAME_ID: &str = "stellar-blade";

/// A live frame older than this means the game is closed (the mod writes 5 times a second).
const LIVE_FOR_MS: u64 = 30_000;

pub struct StellarBladeCollector {
    telemetry: PathBuf,
    save_dir: PathBuf,
    /// Use this slot instead of the newest save's.
    slot: Option<u8>,
    rules: SaveRules,
    /// How often the save folder is looked at (and the telemetry file, if no change event came).
    pub poll: Duration,
}

impl StellarBladeCollector {
    pub fn new(telemetry: impl Into<PathBuf>, save_dir: impl Into<PathBuf>, slot: Option<u8>) -> Self {
        Self { telemetry: telemetry.into(), save_dir: save_dir.into(), slot, rules: SaveRules::default(), poll: Duration::from_secs(2) }
    }

    /// The pack's `save_rules.toml`; without it only pickups and cans are marked done.
    pub fn with_rules(mut self, rules: SaveRules) -> Self {
        self.rules = rules;
        self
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

/// What the current slot's save says, and which version of the file that was.
#[derive(Default)]
struct Saved {
    slot: Option<String>,
    /// Modification time and size of the file last read (or tried).
    stamp: Option<(SystemTime, u64)>,
    flags: Vec<String>,
    play_seconds: Option<i64>,
    camp: Option<Location>,
}

impl Saved {
    fn new(data: &SaveData, rules: &SaveRules) -> Self {
        let camp = data.map_name.clone().zip(data.camp_coords()).map(|(scene_id, coords)| Location {
            scene_id,
            region_id: None,
            floor_id: None,
            coords,
            heading_deg: None,
        });
        Self { flags: data.flags(rules), play_seconds: data.play_seconds, camp, ..Self::default() }
    }

    /// Read the slot's save again if the file changed. Returns whether anything to publish did.
    async fn refresh(&mut self, dir: &Path, slot: Option<&str>, rules: &SaveRules) -> bool {
        let mut changed = false;
        if self.slot.as_deref() != slot {
            // Never show one slot's progress on another.
            *self = Self { slot: slot.map(str::to_string), ..Self::default() };
            changed = true;
        }
        let Some(slot) = slot else { return changed };
        let path = dir.join(format!("StellarBladeSave{slot}.sav"));
        let stamp = std::fs::metadata(&path).ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        if stamp.is_none() || stamp == self.stamp {
            return changed;
        }
        self.stamp = stamp;
        let read = tokio::task::spawn_blocking(move || read_save(&path)).await;
        match read.map_err(anyhow::Error::from).and_then(|r| r) {
            Ok(data) => {
                let next = Self::new(&data, rules);
                tracing::info!("save slot {slot}: {} done", next.flags.len());
                *self = Self { slot: self.slot.take(), stamp, ..next };
                true
            }
            // Probably still being written: keep what we had; the next change is read again.
            Err(e) => {
                tracing::warn!("{e:#}");
                changed
            }
        }
    }
}

fn is_live(frame: &TelemetryFrame) -> bool {
    // 0 means "no timestamp", which counts as just sampled.
    frame.ts_ms == 0 || now_ms().saturating_sub(frame.ts_ms) < LIVE_FOR_MS
}

/// The frame to publish: the live one while the game runs, else the save's last camp (or, if the save
/// doesn't say where that is, the old live position), always with the save's slot and progress.
fn merge(live: Option<&TelemetryFrame>, saved: &Saved, save_time: Option<SystemTime>) -> Option<TelemetryFrame> {
    let closed = !live.is_some_and(is_live);
    let mut frame = match live {
        Some(f) if !(closed && saved.camp.is_some()) => f.clone(),
        _ => {
            saved.slot.as_ref()?;
            TelemetryFrame {
                v: PROTOCOL_VERSION,
                game_id: GAME_ID.into(),
                source: Source::SaveWatcher,
                // Never 0: that means "no timestamp", which the UI treats as just sampled.
                ts_ms: save_time
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(1, |d| (d.as_millis() as u64).max(1)),
                session: Session::default(),
                location: saved.camp.clone(),
                context: BTreeMap::new(),
                progress: Progress::default(),
            }
        }
    };
    frame.game_id = GAME_ID.into();
    frame.session.profile_slot = saved.slot.clone();
    frame.progress.flags_set = saved.flags.clone();
    if let Some(s) = saved.play_seconds {
        frame.progress.counters.insert("seconds".into(), s);
    }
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
        let mut saved = Saved::default();
        let mut was_live = false;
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
                }
                slot = next;
                changed |= saved.refresh(&self.save_dir, slot.0.as_deref(), &self.rules).await;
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
            // The game closing changes nothing on disk, so look at the live frame's age too.
            let now_live = live.as_ref().is_some_and(is_live);
            changed |= now_live != was_live;
            was_live = now_live;
            if changed && let Some(frame) = merge(live.as_ref(), &saved, slot.1) {
                hub.publish(frame);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn_collector;
    use crate::stellar_blade_save::tests::synthetic;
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

        // The mod writes: position plus the slot. (No timestamp: counts as just sampled.)
        let live = r#"{"game_id":"stellar-blade","source":"file",
            "location":{"scene_id":"E03_WasteLand_P","coords":[1,2,3],"heading_deg":90}}"#;
        std::fs::write(&telemetry, live).unwrap();
        let f = next(&mut rx, |f| f.location.is_some()).await;
        assert_eq!((f.session.profile_slot.as_deref(), f.source), (Some("01"), Source::File));

        // Another slot is saved: the position stays.
        save(&saves, "StellarBladeSave00.sav", 2000);
        let f = next(&mut rx, |f| f.session.profile_slot.as_deref() == Some("00")).await;
        assert_eq!(f.location.unwrap().coords, [1.0, 2.0, 3.0]);
        task.abort();
    }

    #[tokio::test]
    async fn progress_follows_the_save_and_the_camp_stands_in_when_the_game_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let telemetry = dir.path().join("t.json");
        let path = dir.path().join("StellarBladeSave01.sav");
        let write = |items: &[&str], secs: u64| {
            let envs = [("camp", "NotFirst", true, [100.0, 200.0, 300.0])];
            std::fs::write(&path, synthetic("camp", &envs, &[("got", true)], items)).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        };
        write(&["Can_001"], 1000);
        // A live file left over from an earlier session.
        std::fs::write(&telemetry, r#"{"game_id":"stellar-blade","source":"file","ts_ms":5000,
            "location":{"scene_id":"Old_P","coords":[9,9,9]}}"#).unwrap();
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let mut collector = StellarBladeCollector::new(&telemetry, dir.path(), None);
        collector.poll = Duration::from_millis(50);
        let task = spawn_collector(collector, hub.clone());

        let f = next(&mut rx, |_| true).await;
        assert_eq!((f.source, f.ts_ms), (Source::SaveWatcher, 1_000_000));
        let at = f.location.unwrap();
        assert_eq!((at.scene_id.as_str(), at.coords), ("E03_Test_P", [2.0, 3.0, 1.0]));
        assert_eq!(f.progress.flags_set, ["can:Can_001", "item:got"]);
        assert_eq!(f.progress.counters["seconds"], 321);

        // The game runs: the live position, with the save's progress.
        let live = format!(r#"{{"game_id":"stellar-blade","source":"file","ts_ms":{},
            "location":{{"scene_id":"E03_Test_P","coords":[1,2,3]}}}}"#, now_ms());
        std::fs::write(&telemetry, live).unwrap();
        let f = next(&mut rx, |f| f.source == Source::File).await;
        assert_eq!(f.progress.flags_set, ["can:Can_001", "item:got"]);

        // A half-written save keeps the old progress; the finished one is read.
        std::fs::write(&path, b"EVAS").unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(hub.latest().unwrap().progress.flags_set.len(), 2);
        write(&["Can_001", "Can_002"], 2000);
        let f = next(&mut rx, |f| f.progress.flags_set.len() == 3).await;
        assert_eq!(f.location.unwrap().coords, [1.0, 2.0, 3.0]);

        // Another slot's unreadable save must not inherit this one's progress.
        save(dir.path(), "StellarBladeSave00.sav", 3000);
        let f = next(&mut rx, |f| f.session.profile_slot.as_deref() == Some("00")).await;
        assert!(f.progress.flags_set.is_empty());
        task.abort();
    }

    #[test]
    fn an_ageing_live_frame_gives_way_to_the_camp() {
        let camp = Location { scene_id: "C".into(), region_id: None, floor_id: None, coords: [0.0; 3], heading_deg: None };
        let saved = Saved { slot: Some("01".into()), camp: Some(camp), ..Saved::default() };
        let mut live: TelemetryFrame = serde_json::from_str(r#"{"game_id":"stellar-blade","source":"file",
            "location":{"scene_id":"L","coords":[1,1,1]}}"#).unwrap();
        let scene = |live: &TelemetryFrame, saved: &Saved| merge(Some(live), saved, None).unwrap().location.unwrap().scene_id;
        live.ts_ms = now_ms() - LIVE_FOR_MS / 2;
        assert_eq!(scene(&live, &saved), "L");
        live.ts_ms = now_ms() - LIVE_FOR_MS - 1;
        assert_eq!(scene(&live, &saved), "C");
        // A save that doesn't say where the camp is leaves the old position.
        assert_eq!(scene(&live, &Saved { slot: Some("01".into()), ..Saved::default() }), "L");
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
