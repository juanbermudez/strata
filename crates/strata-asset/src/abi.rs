//! Frozen little-endian ABI records for `STR2` containers, GPU deformation,
//! and organic rendering.

use bytemuck::{Pod, Zeroable};

pub const STR2_MAGIC: [u8; 4] = *b"STR2";
pub const STR2_VERSION: u16 = 1;
pub const STR2_KIND_DEFORMABLE_MESH: u16 = 1;
pub const STR2_KIND_RIGID_MESH: u16 = 2;
pub const STR2_KIND_ANIM_BANK: u16 = 3;
pub const STR2_MAX_SECTIONS: u32 = 64;
pub const STR2_MAX_JOINTS: u32 = 256;
pub const STR2_MAX_CHUNK_DECODED: u32 = 16 * 1024 * 1024;
pub const STR2_WEB_MAX_OUTSTANDING: u64 = 32 * 1024 * 1024;

pub const CODEC_RAW: u8 = 0;
pub const CODEC_MESHOPT_VERTEX: u8 = 1;
pub const CODEC_MESHOPT_INDEX: u8 = 2;
pub const CODEC_MESHOPT_SEQ: u8 = 3;
pub const CODEC_ZSTD_NATIVE: u8 = 4;

pub const FILTER_NONE: u8 = 0;
pub const FILTER_OCTAHEDRAL: u8 = 1;
pub const FILTER_QUATERNION: u8 = 2;
pub const FILTER_EXPONENTIAL: u8 = 3;

pub const SKIN_JOB_FLAG_MORPHS: u32 = 1 << 0;
pub const SKIN_JOB_FLAG_INFLUENCE_12B: u32 = 1 << 1;
pub const SKIN_JOB_FLAG_DQS_RESERVED: u32 = 1 << 2;
pub const SKIN_JOB_FLAGS_KNOWN_MASK: u32 = SKIN_JOB_FLAG_MORPHS | SKIN_JOB_FLAG_INFLUENCE_12B;

pub const JOINT_FLAG_EYELID_UPPER: u32 = 1 << 0;
pub const JOINT_FLAG_EYELID_LOWER: u32 = 1 << 1;
pub const JOINT_FLAG_JAW: u32 = 1 << 2;
pub const JOINT_FLAG_LOOK_AT_HEAD: u32 = 1 << 3;
pub const JOINT_FLAG_LOOK_AT_EYE: u32 = 1 << 4;

pub const LOD_FLAG_MORPHS: u32 = 1 << 0;
pub const LOD_FLAG_GROOM: u32 = 1 << 1;
pub const LOD_FLAG_PORTRAIT: u32 = 1 << 2;

pub const NO_PARENT: u32 = u32::MAX;
pub const NO_WRINKLE_ZONE: u32 = u32::MAX;

pub const FOURCC_VTX4: u32 = u32::from_le_bytes(*b"VTX4");
pub const FOURCC_QVTX: u32 = u32::from_le_bytes(*b"QVTX");
pub const FOURCC_QSCL: u32 = u32::from_le_bytes(*b"QSCL");
pub const FOURCC_IDX4: u32 = u32::from_le_bytes(*b"IDX4");
pub const FOURCC_SKN8: u32 = u32::from_le_bytes(*b"SKN8");
pub const FOURCC_SK12: u32 = u32::from_le_bytes(*b"SK12");
pub const FOURCC_MSPN: u32 = u32::from_le_bytes(*b"MSPN");
pub const FOURCC_MDLT: u32 = u32::from_le_bytes(*b"MDLT");
pub const FOURCC_MSCL: u32 = u32::from_le_bytes(*b"MSCL");
pub const FOURCC_GRM1: u32 = u32::from_le_bytes(*b"GRM1");
pub const FOURCC_LODS: u32 = u32::from_le_bytes(*b"LODS");
pub const FOURCC_SUBM: u32 = u32::from_le_bytes(*b"SUBM");
pub const FOURCC_MATR: u32 = u32::from_le_bytes(*b"MATR");
pub const FOURCC_MPRM: u32 = u32::from_le_bytes(*b"MPRM");
pub const FOURCC_SKEL: u32 = u32::from_le_bytes(*b"SKEL");
pub const FOURCC_IBND: u32 = u32::from_le_bytes(*b"IBND");
pub const FOURCC_NAMS: u32 = u32::from_le_bytes(*b"NAMS");
pub const FOURCC_SOCK: u32 = u32::from_le_bytes(*b"SOCK");
pub const FOURCC_TWST: u32 = u32::from_le_bytes(*b"TWST");
pub const FOURCC_CORR: u32 = u32::from_le_bytes(*b"CORR");
pub const FOURCC_CRJT: u32 = u32::from_le_bytes(*b"CRJT");
pub const FOURCC_BSPH: u32 = u32::from_le_bytes(*b"BSPH");
pub const FOURCC_RGCT: u32 = u32::from_le_bytes(*b"RGCT");
pub const FOURCC_CLIP: u32 = u32::from_le_bytes(*b"CLIP");
pub const FOURCC_CLKR: u32 = u32::from_le_bytes(*b"CLKR");
pub const FOURCC_CLKT: u32 = u32::from_le_bytes(*b"CLKT");

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Str2Header32B {
    pub magic: [u8; 4],
    pub version: u16,
    pub kind: u16,
    pub flags: u32,
    pub section_count: u32,
    pub file_len: u64,
    pub dir_offset: u64,
}
const _: () = assert!(core::mem::size_of::<Str2Header32B>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Str2DirEntry32B {
    pub semantic: u32,
    pub codec: u16,
    pub stride: u16,
    pub count: u32,
    pub decoded_len: u32,
    pub offset: u64,
    pub stored_len: u64,
}
const _: () = assert!(core::mem::size_of::<Str2DirEntry32B>() == 32);

impl Str2DirEntry32B {
    #[inline]
    pub const fn codec_id(self) -> u8 {
        (self.codec & 0xFF) as u8
    }

    #[inline]
    pub const fn filter_id(self) -> u8 {
        (self.codec >> 8) as u8
    }

    #[inline]
    pub const fn pack_codec(codec_id: u8, filter_id: u8) -> u16 {
        (codec_id as u16) | ((filter_id as u16) << 8)
    }
}

/// Binary-identical mirror of `strata_render::geometry::Vertex44B`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Vertex44B {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [i16; 4],
    pub uv: [f32; 2],
    pub surface: [u8; 4],
}
const _: () = assert!(core::mem::size_of::<Vertex44B>() == 44);
const _: () = assert!(core::mem::align_of::<Vertex44B>() == 4);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct QVtx24B {
    pub pos: [u16; 3],
    pub normal_oct: [i16; 2],
    pub tangent_oct: [i16; 2],
    pub uv: [u16; 2],
    pub surface: [u8; 4],
    pub tangent_sign: i8,
    pub pad: u8,
}
const _: () = assert!(core::mem::size_of::<QVtx24B>() == 24);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct QScale48B {
    pub pos_min: [f32; 4],
    pub pos_extent: [f32; 4],
    pub uv_min_extent: [f32; 4],
}
const _: () = assert!(core::mem::size_of::<QScale48B>() == 48);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct LodRange48B {
    pub vertex_start: u32,
    pub vertex_count: u32,
    pub morph_vertex_count: u32,
    pub index_start: u32,
    pub index_count: u32,
    pub span_start: u32,
    pub delta_start: u32,
    pub delta_count: u32,
    pub world_error_m: f32,
    pub groom_start: u32,
    pub groom_count: u32,
    pub flags: u32,
}
const _: () = assert!(core::mem::size_of::<LodRange48B>() == 48);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct Submesh16B {
    pub lod: u32,
    pub index_start: u32,
    pub index_count: u32,
    pub material_slot: u32,
}
const _: () = assert!(core::mem::size_of::<Submesh16B>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct MaterialRef48B {
    pub model: u32,
    pub flags: u32,
    pub params_index: u32,
    pub pad: u32,
    pub texset_sha256: [u8; 32],
}
const _: () = assert!(core::mem::size_of::<MaterialRef48B>() == 48);

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct OrganicMat256B {
    pub slots: [[f32; 4]; 16],
}
const _: () = assert!(core::mem::size_of::<OrganicMat256B>() == 256);
const _: () = assert!(core::mem::align_of::<OrganicMat256B>() == 16);

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct OrganicDraw64 {
    pub indices: [u32; 4],
    pub state: [f32; 4],
    pub wrinkles: [f32; 4],
    pub coat: [f32; 4],
}
const _: () = assert!(core::mem::size_of::<OrganicDraw64>() == 64);
const _: () = assert!(core::mem::align_of::<OrganicDraw64>() == 16);

/// 64-byte joint record. Uses 8-byte `pad: [f32; 2]` to match the frozen
/// `SKEL` section stride of 64 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct SkelJoint64B {
    pub parent: u32,
    pub name_off: u32,
    pub name_len: u32,
    pub flags: u32,
    pub rest_t: [f32; 3],
    pub rest_r: [f32; 4],
    pub rest_s: [f32; 3],
    pub pad: [f32; 2],
}
const _: () = assert!(core::mem::size_of::<SkelJoint64B>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Ibind48B {
    pub rows: [[f32; 4]; 3],
}
const _: () = assert!(core::mem::size_of::<Ibind48B>() == 48);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Socket64B {
    pub joint: u32,
    pub name_off: u32,
    pub name_len: u32,
    pub pad: u32,
    pub local: [[f32; 4]; 3],
}
const _: () = assert!(core::mem::size_of::<Socket64B>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct TwistLink32B {
    pub source: u32,
    pub target: u32,
    pub axis_local: [f32; 3],
    pub fraction: f32,
    pub pad: [u32; 2],
}
const _: () = assert!(core::mem::size_of::<TwistLink32B>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CorrDriver32B {
    pub driver_id: u32,
    pub morph_target: u32,
    pub joint_start: u32,
    pub joint_count: u32,
    pub radius_rad: f32,
    pub gain: f32,
    pub wrinkle_zone: u32,
    pub flags: u32,
}
const _: () = assert!(core::mem::size_of::<CorrDriver32B>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct CorrJoint32B {
    pub joint: u32,
    pub pad: [u32; 3],
    pub center: [f32; 4],
}
const _: () = assert!(core::mem::size_of::<CorrJoint32B>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct JointBounds32B {
    pub center: [f32; 3],
    pub radius: f32,
    pub half_extent: [f32; 3],
    pub pad: f32,
}
const _: () = assert!(core::mem::size_of::<JointBounds32B>() == 32);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct RigContractRef64B {
    pub family_sha256: [u8; 32],
    pub joint_names_sha256: [u8; 32],
}
const _: () = assert!(core::mem::size_of::<RigContractRef64B>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SkinInfluence8B {
    pub joints: [u8; 4],
    pub weights: [u8; 4],
}
const _: () = assert!(core::mem::size_of::<SkinInfluence8B>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SkinInfluence12B {
    pub words: [u32; 3],
}
const _: () = assert!(core::mem::size_of::<SkinInfluence12B>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct MorphDelta16B {
    pub id_dpx: u32,
    pub dpy_dpz: u32,
    pub dnx_dny: u32,
    pub dnz_reserved: u32,
}
const _: () = assert!(core::mem::size_of::<MorphDelta16B>() == 16);

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct MorphTargetScale16B {
    pub pos_scale: [f32; 3],
    pub nrm_scale: f32,
}
const _: () = assert!(core::mem::size_of::<MorphTargetScale16B>() == 16);
const _: () = assert!(core::mem::align_of::<MorphTargetScale16B>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct GroomVertex16B {
    pub root_uv: [f32; 2],
    pub comb_dir: [i16; 2],
    pub meta: [u8; 4],
}
const _: () = assert!(core::mem::size_of::<GroomVertex16B>() == 16);

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SkinBatch48 {
    pub u0: [u32; 4],
    pub u1: [u32; 4],
    pub u2: [u32; 4],
}
const _: () = assert!(core::mem::size_of::<SkinBatch48>() == 48);
const _: () = assert!(core::mem::align_of::<SkinBatch48>() == 16);

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct SkinJob16B {
    pub dst_vertex_base: u32,
    pub palette_row_base: u32,
    pub weight_vec4_base: u32,
    pub flags: u32,
}
const _: () = assert!(core::mem::size_of::<SkinJob16B>() == 16);
const _: () = assert!(core::mem::align_of::<SkinJob16B>() == 16);
