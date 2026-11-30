//! Readers for the player's own copy of Stellar Blade (Unreal Engine 4.26), used to build its
//! GameAtlas Map Pack: IoStore containers, zen packages, `.usmap` type maps, unversioned
//! properties, DataTables, StringTables and Texture2D (map pictures and icons), plus the classic `.pak` and `.locres` texts.
//!
//! Nothing from the game is shipped with GameAtlas: these readers run on the player's PC.
//! Only what Stellar Blade uses is implemented; anything else is an error, not a guess.

pub mod art;
pub mod build;
pub mod datatable;
pub mod iostore;
pub mod levels;
pub mod locres;
pub mod pak;
pub mod props;
pub mod reader;
pub mod texture;
pub mod usmap;
pub mod zen;
