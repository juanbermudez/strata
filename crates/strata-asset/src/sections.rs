//! Canonical STR2 section catalogue.

use crate::abi::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionSpec {
    pub semantic: u32,
    pub stride: u16,
    pub allowed_codecs: &'static [u8],
}

pub(crate) struct SectionRule {
    pub spec: SectionSpec,
    pub kinds: u8,
    pub required: u8,
}

const DEFORMABLE: u8 = 1;
const RIGID: u8 = 2;
const ANIMATION: u8 = 4;
const MESH: u8 = DEFORMABLE | RIGID;
const SKELETON: u8 = DEFORMABLE | ANIMATION;

const RAW: &[u8] = &[CODEC_RAW];
const VERTEX: &[u8] = &[CODEC_RAW, CODEC_MESHOPT_VERTEX];
const INDEX: &[u8] = &[CODEC_RAW, CODEC_MESHOPT_INDEX, CODEC_MESHOPT_SEQ];
const BLOB: &[u8] = &[CODEC_RAW, CODEC_ZSTD_NATIVE];

const fn rule(
    semantic: u32,
    stride: u16,
    allowed_codecs: &'static [u8],
    kinds: u8,
    required: u8,
) -> SectionRule {
    SectionRule {
        spec: SectionSpec {
            semantic,
            stride,
            allowed_codecs,
        },
        kinds,
        required,
    }
}

pub(crate) const SECTIONS: [SectionRule; 26] = [
    rule(FOURCC_VTX4, 44, VERTEX, MESH, 0),
    rule(FOURCC_QVTX, 24, VERTEX, MESH, 0),
    rule(FOURCC_QSCL, 48, RAW, MESH, 0),
    rule(FOURCC_IDX4, 4, INDEX, MESH, MESH),
    rule(FOURCC_SKN8, 8, VERTEX, DEFORMABLE, 0),
    rule(FOURCC_SK12, 12, VERTEX, DEFORMABLE, 0),
    rule(FOURCC_MSPN, 4, VERTEX, DEFORMABLE, 0),
    rule(FOURCC_MDLT, 16, VERTEX, DEFORMABLE, 0),
    rule(FOURCC_MSCL, 16, RAW, DEFORMABLE, 0),
    rule(FOURCC_GRM1, 16, VERTEX, DEFORMABLE, 0),
    rule(FOURCC_LODS, 48, RAW, MESH, MESH),
    rule(FOURCC_SUBM, 16, RAW, MESH, MESH),
    rule(FOURCC_MATR, 48, RAW, MESH, MESH),
    rule(FOURCC_MPRM, 256, RAW, MESH, 0),
    rule(FOURCC_SKEL, 64, RAW, SKELETON, SKELETON),
    rule(FOURCC_IBND, 48, RAW, DEFORMABLE, DEFORMABLE),
    rule(FOURCC_NAMS, 1, BLOB, SKELETON, SKELETON),
    rule(FOURCC_SOCK, 64, RAW, DEFORMABLE, 0),
    rule(FOURCC_TWST, 32, RAW, DEFORMABLE, 0),
    rule(FOURCC_CORR, 32, RAW, DEFORMABLE, 0),
    rule(FOURCC_CRJT, 32, RAW, DEFORMABLE, 0),
    rule(FOURCC_BSPH, 32, RAW, DEFORMABLE, DEFORMABLE),
    rule(FOURCC_RGCT, 64, RAW, SKELETON, SKELETON),
    rule(FOURCC_CLIP, 1, BLOB, SKELETON, ANIMATION),
    rule(FOURCC_CLKR, 8, VERTEX, SKELETON, 0),
    rule(FOURCC_CLKT, 12, VERTEX, SKELETON, 0),
];

pub(crate) fn section_index(semantic: u32) -> Option<usize> {
    SECTIONS
        .iter()
        .position(|rule| rule.spec.semantic == semantic)
}

pub fn section_spec(semantic: u32) -> Option<SectionSpec> {
    section_index(semantic).map(|index| SECTIONS[index].spec)
}

pub(crate) fn valid_filter(semantic: u32, codec: u8, filter: u8) -> bool {
    if codec != CODEC_MESHOPT_VERTEX {
        return filter == FILTER_NONE;
    }
    match semantic {
        FOURCC_CLKR => filter == FILTER_QUATERNION,
        FOURCC_CLKT => filter == FILTER_EXPONENTIAL,
        _ => filter <= FILTER_EXPONENTIAL,
    }
}
