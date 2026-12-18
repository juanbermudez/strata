use alloc::vec::Vec;
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use crate::UiRect;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SocketAnchor3D {
    pub id: u32,
    pub world_pos: Vec3,
    pub callout_size: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadialCalloutPlacement {
    pub id: u32,
    pub anchor_px: [f32; 2],
    pub elbow_px: [f32; 2],
    pub box_rect: UiRect,
}

pub struct RadialLeaderCluster;

impl RadialLeaderCluster {
    pub fn solve(
        _view_proj: Mat4,
        _viewport: [f32; 2],
        _silhouette_bounds: UiRect,
        _sockets: &[SocketAnchor3D],
    ) -> Vec<RadialCalloutPlacement> {
        Vec::new()
    }
}
