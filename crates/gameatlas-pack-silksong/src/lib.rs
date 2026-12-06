//! Build the GameAtlas Map Pack for Hollow Knight: Silksong from the player's own game files (Addressables
//! bundles, which keep their type trees): the in-game map's room pictures and pins (`maps_assets_all.bundle`), and
//! in every scene bundle the objects the save tracks, placed on the map with the game's own compass formula.
//! Nothing from the game is shipped.

pub mod build;
pub mod bundles;
pub mod icons;
pub mod items;
pub mod level;
pub mod map;
pub mod scene;
