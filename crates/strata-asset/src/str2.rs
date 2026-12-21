//! `STR2` mesh representation and view adapters.

use alloc::vec::Vec;

use bytemuck::{pod_read_unaligned, Pod};

use crate::abi::*;
use crate::deform_ref::DeformMeshView;
use crate::error::{AssetCode, Str2Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadProfile {
    Native,
    Web,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Str2Mesh {
    pub kind: u16,
    pub vertices: Vec<Vertex44B>,
    pub indices: Vec<u32>,
    pub influences: Vec<u32>,
    pub influence_words: u32,
    pub spans: Vec<u32>,
    pub deltas: Vec<MorphDelta16B>,
    pub scales: Vec<MorphTargetScale16B>,
    pub groom: Vec<GroomVertex16B>,
    pub lods: Vec<LodRange48B>,
    pub submeshes: Vec<Submesh16B>,
    pub materials: Vec<MaterialRef48B>,
    pub material_params: Vec<OrganicMat256B>,
    pub joints: Vec<SkelJoint64B>,
    pub inverse_binds: Vec<Ibind48B>,
    pub names: Vec<u8>,
    pub sockets: Vec<Socket64B>,
    pub twist_links: Vec<TwistLink32B>,
    pub corrective_drivers: Vec<CorrDriver32B>,
    pub corrective_joints: Vec<CorrJoint32B>,
    pub joint_bounds: Vec<JointBounds32B>,
    pub rig_contract_ref: Option<RigContractRef64B>,
    pub clip_bank: Vec<u8>,
    pub clip_rot_keys: Vec<[i16; 4]>,
    pub clip_trs_keys: Vec<[f32; 3]>,
}

impl Str2Mesh {
    pub fn view(&self) -> DeformMeshView<'_> {
        DeformMeshView {
            vertices: &self.vertices,
            influences: &self.influences,
            influence_words: self.influence_words,
            spans: &self.spans,
            deltas: &self.deltas,
            scales: &self.scales,
            lods: &self.lods,
        }
    }
}

impl SkinBatch48 {
    /// Validates the runtime batch flags. STR2 carries LOD flags in its LODS records.
    pub fn validate_flags(&self) -> Result<(), Str2Error> {
        if self.u2[3] != 0 {
            return Err(asset_error(AssetCode::Flags, "reserved skin batch flags"));
        }
        Ok(())
    }
}

pub(crate) fn asset_error(code: AssetCode, message: &str) -> Str2Error {
    Str2Error::Code {
        code,
        message: message.into(),
    }
}

pub(crate) fn record_range<T>(records: &[T], start: u32, count: u32) -> Option<&[T]> {
    let start = start as usize;
    records.get(start..start.checked_add(count as usize)?)
}

pub(crate) trait LeRecord: Pod {
    fn le_order(self) -> Self;
}

macro_rules! le_integer {
    ($($ty:ty),+) => {
        $(impl LeRecord for $ty {
            fn le_order(self) -> Self {
                self.to_le()
            }
        })+
    };
}
le_integer!(u8, i8, u16, i16, u32, u64);

impl LeRecord for f32 {
    fn le_order(self) -> Self {
        Self::from_bits(self.to_bits().to_le())
    }
}

impl<T: LeRecord, const N: usize> LeRecord for [T; N]
where
    Self: Pod,
{
    fn le_order(self) -> Self {
        self.map(LeRecord::le_order)
    }
}

macro_rules! le_fields {
    ($ty:ident { $($field:ident),+ $(,)? }) => {
        impl LeRecord for $ty {
            fn le_order(self) -> Self {
                Self { $($field: self.$field.le_order()),+ }
            }
        }
    };
}

le_fields!(Str2Header32B {
    magic,
    version,
    kind,
    flags,
    section_count,
    file_len,
    dir_offset
});
le_fields!(Str2DirEntry32B {
    semantic,
    codec,
    stride,
    count,
    decoded_len,
    offset,
    stored_len
});
le_fields!(Vertex44B {
    position,
    normal,
    tangent,
    uv,
    surface
});
le_fields!(QVtx24B {
    pos,
    normal_oct,
    tangent_oct,
    uv,
    surface,
    tangent_sign,
    pad
});
le_fields!(QScale48B {
    pos_min,
    pos_extent,
    uv_min_extent
});
le_fields!(LodRange48B {
    vertex_start,
    vertex_count,
    morph_vertex_count,
    index_start,
    index_count,
    span_start,
    delta_start,
    delta_count,
    world_error_m,
    groom_start,
    groom_count,
    flags,
});
le_fields!(Submesh16B {
    lod,
    index_start,
    index_count,
    material_slot
});
le_fields!(MaterialRef48B {
    model,
    flags,
    params_index,
    pad,
    texset_sha256
});
le_fields!(OrganicMat256B { slots });
le_fields!(SkelJoint64B {
    parent,
    name_off,
    name_len,
    flags,
    rest_t,
    rest_r,
    rest_s,
    pad
});
le_fields!(Ibind48B { rows });
le_fields!(Socket64B {
    joint,
    name_off,
    name_len,
    pad,
    local
});
le_fields!(TwistLink32B {
    source,
    target,
    axis_local,
    fraction,
    pad
});
le_fields!(CorrDriver32B {
    driver_id,
    morph_target,
    joint_start,
    joint_count,
    radius_rad,
    gain,
    wrinkle_zone,
    flags
});
le_fields!(CorrJoint32B { joint, pad, center });
le_fields!(JointBounds32B {
    center,
    radius,
    half_extent,
    pad
});
le_fields!(RigContractRef64B {
    family_sha256,
    joint_names_sha256
});
le_fields!(MorphDelta16B {
    id_dpx,
    dpy_dpz,
    dnx_dny,
    dnz_reserved
});
le_fields!(MorphTargetScale16B {
    pos_scale,
    nrm_scale
});
le_fields!(GroomVertex16B {
    root_uv,
    comb_dir,
    meta
});

pub(crate) fn read_record<T: LeRecord>(bytes: &[u8]) -> T {
    pod_read_unaligned::<T>(bytes).le_order()
}

pub(crate) fn records<T: LeRecord>(bytes: &[u8]) -> impl Iterator<Item = T> + '_ {
    bytes
        .chunks_exact(core::mem::size_of::<T>())
        .map(read_record)
}
