//! Build the `oot-longshot` GameAtlas Map Pack from the player's own copy of Longshot's `romfs`.
//!
//! Nothing from the game is shipped with GameAtlas: this crate reads the game files on the player's
//! PC and writes the map images, markers and manifest into a local pack folder.

pub mod bntx;
pub mod build;
pub mod byml;
pub mod romfs;
