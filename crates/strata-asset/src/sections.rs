//! `STR2` section catalogue helpers.

use crate::abi::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionSpec {
    pub semantic: u32,
    pub stride: u16,
    pub allowed_codecs: &'static [u8],
}

pub fn section_spec(semantic: u32) -> Option<SectionSpec> {
    let spec = match semantic {
        FOURCC_VTX4 => (44, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_QVTX => (24, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_QSCL => (48, &[CODEC_RAW][..]),
        FOURCC_IDX4 => (4, &[CODEC_RAW, CODEC_MESHOPT_INDEX, CODEC_MESHOPT_SEQ][..]),
        FOURCC_SKN8 => (8, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_SK12 => (12, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_MSPN => (4, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_MDLT => (16, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_MSCL => (16, &[CODEC_RAW][..]),
        FOURCC_GRM1 => (16, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_LODS => (48, &[CODEC_RAW][..]),
        FOURCC_SUBM => (16, &[CODEC_RAW][..]),
        FOURCC_MATR => (48, &[CODEC_RAW][..]),
        FOURCC_MPRM => (256, &[CODEC_RAW][..]),
        FOURCC_SKEL => (64, &[CODEC_RAW][..]),
        FOURCC_IBND => (48, &[CODEC_RAW][..]),
        FOURCC_NAMS => (1, &[CODEC_RAW, CODEC_ZSTD_NATIVE][..]),
        FOURCC_SOCK => (64, &[CODEC_RAW][..]),
        FOURCC_TWST => (32, &[CODEC_RAW][..]),
        FOURCC_CORR => (32, &[CODEC_RAW][..]),
        FOURCC_CRJT => (32, &[CODEC_RAW][..]),
        FOURCC_BSPH => (32, &[CODEC_RAW][..]),
        FOURCC_RGCT => (64, &[CODEC_RAW][..]),
        FOURCC_CLIP => (1, &[CODEC_RAW, CODEC_ZSTD_NATIVE][..]),
        FOURCC_CLKR => (8, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        FOURCC_CLKT => (12, &[CODEC_RAW, CODEC_MESHOPT_VERTEX][..]),
        _ => return None,
    };
    Some(SectionSpec {
        semantic,
        stride: spec.0,
        allowed_codecs: spec.1,
    })
}
