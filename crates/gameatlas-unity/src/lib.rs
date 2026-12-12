//! Read Unity player files for GameAtlas pack builders: SerializedFile v17–22 (Unity 2017.3 to 6000.x),
//! UnityFS bundles (LZ4), type trees (the file's own, or built-in layouts for engine classes when a build
//! strips them), GameObject/Transform hierarchies with world positions, Sprites (also from SpriteAtlases) and
//! Texture2D decoding (RGBA32, ARGB32, BGRA32, RGB24, Alpha8, R8, DXT1, DXT5, BC4, BC5, BC7).
//!
//! It only reads the player's own game files; nothing it reads is meant to be stored in a repository.

pub mod assets;
pub mod bundle;
pub mod reader;
pub mod scene;
pub mod serialized;
pub mod sprite;
pub mod texture;
pub mod typetree;
pub mod value;

pub use assets::{Assets, ObjRef};
pub use bundle::Bundle;
pub use scene::{GameObject, Mat4, SceneObject, Transform};
pub use sprite::{SpriteCache, SpriteInfo};
pub use texture::Image;
pub use serialized::{ObjectInfo, SerializedFile, class};
pub use value::{PPtr, Value};
