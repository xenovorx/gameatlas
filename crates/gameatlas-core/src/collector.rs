//! Collectors turn a game's state into `TelemetryFrame`s and publish them to the hub.
//!
//! - [`MockCollector`]: walks a fake player around a pack's scenes (`--mock`).
//! - [`FileWatcherCollector`]: reads a `telemetry.json` that a mod or script rewrites.
//! - [`crate::longshot::LongshotCollector`]: Longshot's live control bridge (`HOS_CONTROL`).

use crate::{Hub, geo, now_ms};
use anyhow::{Context, Result};
use gameatlas_protocol::{
    LayerDef, Location, PackBundle, Progress, SceneDef, Session, Source, TelemetryFrame,
};
use notify::{EventKind, RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::task::JoinHandle;

pub trait Collector: Send + 'static {
    fn name(&self) -> &'static str;
    /// Run until the task is dropped or a fatal error happens.
    fn run(self, hub: Hub) -> impl Future<Output = Result<()>> + Send;
}

/// Spawn a collector on the runtime; errors are logged, not propagated.
pub fn spawn_collector<C: Collector>(collector: C, hub: Hub) -> JoinHandle<()> {
    let name = collector.name();
    tokio::spawn(async move {
        match collector.run(hub).await {
            Ok(()) => tracing::info!(collector = name, "stopped"),
            Err(e) => tracing::error!(collector = name, "failed: {e:#}"),
        }
    })
}

// ---------------------------------------------------------------- mock

/// A fake player for development: a figure-eight walk through each scene of a pack,
/// changing floor and era on a timer and "collecting" markers it passes.
pub struct MockCollector {
    pack: PackBundle,
    tick: Duration,
    /// Seconds spent in each scene before moving to the next.
    pub scene_seconds: f64,
}

impl MockCollector {
    pub fn new(pack: PackBundle) -> Self {
        Self { pack, tick: Duration::from_millis(100), scene_seconds: 60.0 }
    }

    pub fn with_tick(mut self, tick: Duration) -> Self {
        self.tick = tick;
        self
    }

    fn scenes(&self) -> Vec<&SceneDef> {
        self.pack.manifest.scenes.iter().filter(|s| !s.layers.is_empty()).collect()
    }

    /// The frame `t` seconds after start (without collected flags).
    pub fn frame_at(&self, t: f64) -> TelemetryFrame {
        let scenes = self.scenes();
        let game_id = self.pack.manifest.game_id.clone();
        let mut frame = TelemetryFrame {
            v: gameatlas_protocol::PROTOCOL_VERSION,
            game_id,
            source: Source::Mock,
            ts_ms: now_ms(),
            session: Session { profile_slot: Some("mock".into()) },
            location: None,
            context: BTreeMap::new(),
            progress: Progress::default(),
        };
        if scenes.is_empty() {
            return frame;
        }
        let scene = scenes[(t / self.scene_seconds) as usize % scenes.len()];

        // Era: alternate every 30 s if the scene's layers are era-specific.
        let eras: BTreeSet<String> = scene
            .layers
            .iter()
            .filter_map(|l| l.when.get("era").and_then(|v| v.as_str()).map(str::to_string))
            .collect();
        let era = if eras.is_empty() {
            None
        } else {
            let eras: Vec<_> = eras.into_iter().collect();
            Some(eras[(t / 30.0) as usize % eras.len()].clone())
        };
        if let Some(era) = &era {
            frame.context.insert("era".into(), serde_json::json!(era));
        }
        let layers: Vec<&LayerDef> = scene
            .layers
            .iter()
            .filter(|l| match (l.when.get("era").and_then(|v| v.as_str()), &era) {
                (Some(want), Some(have)) => want == have,
                _ => true,
            })
            .collect();
        let layers = if layers.is_empty() { scene.layers.iter().collect() } else { layers };

        // Floor: switch every 20 s between the floors the scene has.
        let floors: Vec<&LayerDef> = {
            let mut seen = BTreeSet::new();
            layers.iter().copied().filter(|l| seen.insert(l.floor_id.clone())).collect()
        };
        let layer = floors[(t / 20.0) as usize % floors.len()];

        let [[x0, z0], [x1, z1]] = layer.world_bounds;
        let (cx, cz) = ((x0 + x1) / 2.0, (z0 + z1) / 2.0);
        let (rx, rz) = ((x1 - x0) * 0.35, (z1 - z0) * 0.35);
        let w = std::f64::consts::TAU / 24.0; // one loop per 24 s
        let x = cx + rx * (w * t).sin();
        let z = cz + rz * (2.0 * w * t).sin();
        let (dx, dz) = (rx * w * (w * t).cos(), 2.0 * rz * w * (2.0 * w * t).cos());
        let y = layer.y_range.map(|[a, b]| (a + b) / 2.0).unwrap_or(0.0);

        frame.location = Some(Location {
            scene_id: scene.id.clone(),
            region_id: None,
            floor_id: layer.floor_id.clone(),
            coords: [round2(x), round2(y), round2(z)],
            heading_deg: Some(geo::normalize_deg(round2(geo::heading_from_delta(dx, dz, self.pack.manifest.north)))),
        });
        frame.progress.counters.insert("seconds".into(), t as i64);
        frame
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

impl Collector for MockCollector {
    fn name(&self) -> &'static str {
        "mock"
    }

    async fn run(self, hub: Hub) -> Result<()> {
        let start = tokio::time::Instant::now();
        let mut collected: BTreeSet<String> = BTreeSet::new();
        let mut interval = tokio::time::interval(self.tick);
        loop {
            interval.tick().await;
            let mut frame = self.frame_at(start.elapsed().as_secs_f64());
            if let Some(loc) = &frame.location {
                // "Collect" flagged markers the fake player walks close to.
                for m in &self.pack.markers {
                    if let Some(flag) = &m.flag
                        && m.scene_id == loc.scene_id
                        && m.floor_id == loc.floor_id
                        && dist_xz(m.coords, loc.coords) < collect_radius(&self.pack, &loc.scene_id)
                    {
                        collected.insert(flag.clone());
                    }
                }
            }
            frame.progress.flags_set = collected.iter().cloned().collect();
            frame.progress.counters.insert("collected".into(), collected.len() as i64);
            hub.publish(frame);
        }
    }
}

fn dist_xz(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn collect_radius(pack: &PackBundle, scene_id: &str) -> f64 {
    pack.manifest
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .and_then(|s| s.layers.first())
        .map(|l| (l.world_bounds[1][0] - l.world_bounds[0][0]) * 0.06)
        .unwrap_or(1.0)
}

// ---------------------------------------------------------------- telemetry file

/// Watches a JSON file holding one `TelemetryFrame` and publishes it whenever it changes.
///
/// Writers should write a temporary file and rename it over the target; the watcher watches the
/// folder (creating it if needed), so renames, re-creations and in-place writes are all seen. A
/// half-written file fails to parse and is skipped until the next change.
pub struct FileWatcherCollector {
    path: PathBuf,
    /// Re-check interval as a fallback for file systems without change events.
    pub poll: Duration,
}

impl FileWatcherCollector {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), poll: Duration::from_secs(2) }
    }
}

pub(crate) fn read_frame(path: &Path) -> Result<TelemetryFrame> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut f: TelemetryFrame =
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;
    if f.source == Source::Mock {
        f.source = Source::File;
    }
    Ok(f)
}

pub(crate) fn modified(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Watch one file through its folder, creating the folder if it isn't there yet (the writer may not
/// have run). Each change to the file sends `()`; keep the watcher alive while receiving.
pub(crate) fn watch_file(path: &Path) -> Result<(notify::RecommendedWatcher, tokio::sync::mpsc::Receiver<()>)> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let file_name = path.file_name().context("telemetry path has no file name")?.to_os_string();
    let (tx, rx) = tokio::sync::mpsc::channel::<()>(16);
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && !matches!(ev.kind, EventKind::Access(_))
            && ev.paths.iter().any(|p| p.file_name() == Some(file_name.as_os_str()))
        {
            let _ = tx.try_send(());
        }
    })?;
    watcher.watch(dir, RecursiveMode::NonRecursive).with_context(|| format!("watching {}", dir.display()))?;
    tracing::info!("watching {}", path.display());
    Ok((watcher, rx))
}

impl Collector for FileWatcherCollector {
    fn name(&self) -> &'static str {
        "file"
    }

    async fn run(self, hub: Hub) -> Result<()> {
        let (watcher, mut rx) = watch_file(&self.path)?;

        let mut last_mtime = None;
        let publish = |hub: &Hub, last_mtime: &mut Option<std::time::SystemTime>| {
            *last_mtime = modified(&self.path);
            match read_frame(&self.path) {
                Ok(f) => hub.publish(f),
                Err(e) => tracing::debug!("{e:#}"),
            }
        };
        if self.path.is_file() {
            publish(&hub, &mut last_mtime);
        }
        let mut poll = tokio::time::interval(self.poll);
        loop {
            tokio::select! {
                got = rx.recv() => {
                    if got.is_none() { break; }
                    // Let a burst of events (write + rename) settle into one read.
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    while rx.try_recv().is_ok() {}
                    publish(&hub, &mut last_mtime);
                }
                _ = poll.tick() => {
                    let m = modified(&self.path);
                    if m.is_some() && m != last_mtime { publish(&hub, &mut last_mtime); }
                }
            }
        }
        drop(watcher);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_pack;
    use gameatlas_protocol::{North, WaypointState};

    fn demo() -> PackBundle {
        load_pack(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/demo")).unwrap().bundle
    }

    #[test]
    fn mock_frames_stay_inside_layer_and_switch_floors() {
        let mock = MockCollector::new(demo());
        let mut floors = BTreeSet::new();
        let mut scenes = BTreeSet::new();
        for i in 0..2400 {
            let t = i as f64 * 0.1;
            let f = mock.frame_at(t);
            let loc = f.location.unwrap();
            scenes.insert(loc.scene_id.clone());
            floors.insert(format!("{}:{:?}", loc.scene_id, loc.floor_id));
            let h = loc.heading_deg.unwrap();
            assert!((0.0..360.0).contains(&h));
        }
        assert!(scenes.len() >= 2, "{scenes:?}");
        assert!(floors.len() >= 3, "{floors:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn mock_publishes_and_collects() {
        let hub = Hub::new(WaypointState::default());
        let task = spawn_collector(MockCollector::new(demo()), hub.clone());
        tokio::time::sleep(Duration::from_secs(30)).await;
        let f = hub.latest().expect("a frame");
        assert_eq!(f.game_id, "demo");
        assert!(!f.progress.flags_set.is_empty(), "the walk should pass at least one marker in 30 s");
        task.abort();
    }

    #[tokio::test]
    async fn file_watcher_sees_atomic_rename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("telemetry.json");
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let task = spawn_collector(FileWatcherCollector::new(&path), hub.clone());
        tokio::time::sleep(Duration::from_millis(200)).await;

        for n in 1..=3u64 {
            let tmp = dir.path().join(".telemetry.json.tmp");
            std::fs::write(&tmp, format!(r#"{{"game_id":"demo","ts_ms":{n}}}"#)).unwrap();
            std::fs::rename(&tmp, &path).unwrap();
            let got = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    rx.changed().await.unwrap();
                    if let Some(f) = rx.borrow_and_update().clone()
                        && f.ts_ms == n
                    {
                        return f;
                    }
                }
            })
            .await
            .expect("frame after rename");
            assert_eq!(got.source, Source::File);
        }
        // A broken write is skipped, the last good frame stays.
        std::fs::write(&path, "{ not json").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(hub.latest().unwrap().ts_ms, 3);
        task.abort();
    }

    #[tokio::test]
    async fn file_watcher_creates_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not/yet/telemetry.json");
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let task = spawn_collector(FileWatcherCollector::new(&path), hub.clone());
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::write(&path, r#"{"game_id":"demo","ts_ms":9}"#).unwrap();
        tokio::time::timeout(Duration::from_secs(5), rx.changed()).await.expect("a frame").unwrap();
        assert_eq!(hub.latest().unwrap().ts_ms, 9);
        task.abort();
    }

    #[test]
    fn north_default_is_neg_z() {
        assert_eq!(demo().manifest.north, North::NegZ);
    }
}
