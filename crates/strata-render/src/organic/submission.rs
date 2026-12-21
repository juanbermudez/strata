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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeshMeta {
    pub joint_count: usize,
    pub target_count: usize,
}

impl From<&strata_asset::Str2Mesh> for MeshMeta {
    fn from(mesh: &strata_asset::Str2Mesh) -> Self {
        Self {
            joint_count: mesh.joints.len(),
            target_count: mesh.scales.len(),
        }
    }
}

/// Admission inputs from the mesh registry, rigid draw list and full UI pool.
/// Rigid ranges encode pose indices, so their full-width keys travel separately.
pub struct MeshMetaLookup<'a, F> {
    pub mesh: F,
    pub rigid_instance_keys: &'a [u64],
    pub watermark_ok: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmissionError {
    UnknownMesh(DeformMeshHandle),
    PoseOutOfRange(u32),
    RigidOverlap(u64),
    DuplicateInstance(u64),
    PaletteLength { expected: usize, actual: usize },
    MorphWeights { targets: usize, actual: usize },
    PortraitEdge(u16),
    PortraitTile(u8),
    PortraitWatermark,
}

fn in_rigid_ranges(pose: u32, ranges: &[crate::MeshRange]) -> bool {
    ranges
        .iter()
        .any(|&(_, first, count)| pose.checked_sub(first).is_some_and(|offset| offset < count))
}

#[test]
fn rigid_ranges_are_half_open() {
    let ranges = [(crate::MeshHandle(0), 1, 2), (crate::MeshHandle(1), 4, 0)];
    for pose in 0..5 {
        assert_eq!(in_rigid_ranges(pose, &ranges), (1..3).contains(&pose));
    }
}

pub fn validate_submission(
    submission: &SceneSubmission<'_>,
    mut mesh_meta_lookup: MeshMetaLookup<'_, impl FnMut(DeformMeshHandle) -> Option<MeshMeta>>,
) -> Result<(), SubmissionError> {
    use crate::portrait::{PORTRAIT_ATLAS_MAX_TILES, PORTRAIT_DEFAULT_EDGE, PORTRAIT_LARGE_EDGE};
    use std::collections::BTreeSet;

    let packet = submission.packet;
    let mut keys = BTreeSet::new();
    for instance in submission.deform {
        let key = instance.instance_key;
        let pose = instance.pose_index;
        if pose as usize >= packet.poses.len() {
            return Err(SubmissionError::PoseOutOfRange(pose));
        }
        if !keys.insert(key) {
            return Err(SubmissionError::DuplicateInstance(key));
        }
        if in_rigid_ranges(pose, packet.mesh_ranges) {
            return Err(SubmissionError::RigidOverlap(key));
        }
        let meta = (mesh_meta_lookup.mesh)(instance.mesh)
            .ok_or(SubmissionError::UnknownMesh(instance.mesh))?;
        if instance.palette.len() != meta.joint_count {
            return Err(SubmissionError::PaletteLength {
                expected: meta.joint_count,
                actual: instance.palette.len(),
            });
        }
        if meta
            .target_count
            .checked_next_multiple_of(4)
            .is_none_or(|min| instance.morph_weights.len() < min)
        {
            return Err(SubmissionError::MorphWeights {
                targets: meta.target_count,
                actual: instance.morph_weights.len(),
            });
        }
    }
    for &key in mesh_meta_lookup.rigid_instance_keys {
        if keys.contains(&key) {
            return Err(SubmissionError::RigidOverlap(key));
        }
    }
    for view in submission.views {
        if let ViewKind::Portrait { edge_px, tile, .. } = view.kind {
            if !matches!(edge_px, PORTRAIT_DEFAULT_EDGE | PORTRAIT_LARGE_EDGE) {
                return Err(SubmissionError::PortraitEdge(edge_px));
            }
            if tile >= PORTRAIT_ATLAS_MAX_TILES {
                return Err(SubmissionError::PortraitTile(tile));
            }
            if edge_px == PORTRAIT_LARGE_EDGE && !mesh_meta_lookup.watermark_ok {
                return Err(SubmissionError::PortraitWatermark);
            }
        }
    }
    Ok(())
}
