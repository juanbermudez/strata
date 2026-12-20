//! `#![no_std] + alloc` STR2 asset container, RigContract verifier, scalar
//! `EXT_meshopt_compression` decoder, and CPU reference deformer oracle.
#![no_std]
extern crate alloc;

pub mod abi;
pub mod deform_ref;
pub mod error;
pub mod meshopt;
pub mod reader;
pub mod rig_contract;
pub mod sections;
pub mod str2;
pub mod writer;

pub use abi::*;
pub use deform_ref::{deform_lod, DeformInput, DeformMeshView, DeformReport};
pub use error::{AssetCode, DeformError, MeshoptError, RigError, Str2Error};
pub use meshopt::{
    apply_filter, decode_index_buffer, decode_index_sequence, decode_vertex_buffer, MeshoptFilter,
};
pub use reader::read_str2;
pub use rig_contract::{verify, JointRole, RigContract};
pub use str2::{ReadProfile, Str2Mesh};
pub use writer::Str2Writer;
