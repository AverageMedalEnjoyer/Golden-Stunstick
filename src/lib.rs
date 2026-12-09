//! Golden Stunstick core library. The GUI binary lives in `main.rs`; all
//! file-format and tool logic lives here so it can be tested headlessly.

pub mod anim;
pub mod compile;
pub mod decompile;
pub mod fixes;
pub mod formats;
pub mod gamefs;
pub mod mapdecompile;
pub mod mapfixes;
pub mod mapgeom;
pub mod mapref;
pub mod mapverify;
pub mod render;
pub mod retarget;
pub mod scene;
pub mod sound;
pub mod verify;
