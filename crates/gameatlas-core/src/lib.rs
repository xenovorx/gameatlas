//! GameAtlas core: the state hub, collectors, Map Pack loading and waypoint storage.

pub mod collector;
pub mod geo;
pub mod hub;
pub mod longshot;
pub mod longshot_save;
pub mod pack;
pub mod stellar_blade;
pub mod stellar_blade_save;
pub mod waypoints;
pub mod team_cherry;
pub mod team_cherry_save;
pub mod wwhd;

pub use collector::{Collector, FileWatcherCollector, MockCollector, spawn_collector};
pub use hub::Hub;
pub use longshot::{LongshotCollector, LongshotRules};
pub use pack::{Pack, discover_packs, load_pack};
pub use stellar_blade::StellarBladeCollector;
pub use stellar_blade_save::SaveRules;
pub use team_cherry::{TeamCherryCollector, TeamCherryRules};
pub use waypoints::WaypointStore;
pub use wwhd::WwhdCollector;

/// Unix time now, in milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
