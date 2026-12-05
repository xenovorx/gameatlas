//! Builds the GameAtlas Map Pack for The Wind Waker HD (the `wwhd` recomp port) from the player's own
//! game files, the TWWHD Randomizer's location list (MIT) and, for now, the map pictures that
//! wwhd-phone-map's Python builders drew from the same game files. Nothing from the game ships with GameAtlas.

pub mod art;
pub mod build;
pub mod formats;
pub mod places;
