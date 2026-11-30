//! Readers for the player's own copy of Stellar Blade (Unreal Engine 4.26), used to build its
//! GameAtlas Map Pack: IoStore containers, zen packages, `.usmap` type maps, unversioned
//! properties, DataTables, StringTables and Texture2D.
//!
//! Nothing from the game is shipped with GameAtlas: these readers run on the player's PC.
//! Only what Stellar Blade uses is implemented; anything else is an error, not a guess.

pub mod datatable;
pub mod iostore;
pub mod props;
pub mod reader;
pub mod texture;
pub mod usmap;
pub mod zen;
