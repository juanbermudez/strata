//! Compute deformation pre-pass (`Pass 0`) and persistent `DeformArena`.

pub mod arena;
pub mod dispatch;

pub use arena::DeformArena;
pub(crate) use dispatch::encode_pass0;
