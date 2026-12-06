//! Build the GameAtlas Map Pack for Hollow Knight from the player's own game files (Unity 6, no type trees):
//! the in-game map's room pictures and pins (`resources.assets`), and in every scene (`levelN`) the objects the
//! save tracks, placed on the map with the game's own compass formula. Nothing from the game is shipped.

pub mod build;
pub mod fsm;
pub mod icons;
pub mod items;
pub mod level;
pub mod map;
