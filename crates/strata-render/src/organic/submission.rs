//! `SceneSubmission` and organic instance submission descriptors.

use crate::{CameraDesc, FramePacket};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewTime {
    pub micros: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DeformMeshHandle(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrganicParams {
    pub water_film: f32,
    pub soak: f32,
    pub blink: f32,
    pub pupil: f32,
    pub wrinkles: [f32; 4],
    pub coat_length_scale: f32,
    pub droop_scale: f32,
    pub lid_occlusion: f32,
}

pub struct DeformInstance<'a> {
    pub instance_key: u64,
    pub mesh: DeformMeshHandle,
    pub pose_index: u32,
    pub pose_generation: u64,
    pub palette: &'a [[f32; 12]],
    pub morph_weights: &'a [f32],
    pub organic: OrganicParams,
    pub lod_bias_px: f32,
    pub casts_shadow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    Main,
    Portrait {
        instance_key: u64,
        edge_px: u16,
        tile: u8,
    },
    Mirror,
}

#[derive(Clone, Copy, Debug)]
pub struct ViewRequest {
    pub kind: ViewKind,
    pub camera: CameraDesc,
}

pub struct SceneSubmission<'a> {
    pub packet: &'a FramePacket<'a>,
    pub deform: &'a [DeformInstance<'a>],
    pub views: &'a [ViewRequest],
    pub ui: &'a strata_ui::UiScene,
    pub view_time: ViewTime,
}
