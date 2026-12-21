//! Headless `UiScene` and resolved snapshot types (`[SPEC-ORG-40]`, Coldwave #8a).

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

use crate::{UiNodeId, UiRect, UiStateMask};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiImageSource {
    #[default]
    PortraitAtlas,
    ImageAtlas,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiImageRef {
    pub source: UiImageSource,
    pub tile: u16,
    pub uv_rect: [f32; 4],
    pub corner_radius_px: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiNodeKind {
    #[default]
    Container,
    Panel,
    Button,
    Label,
    TextInput,
    Plot,
    Heatmap,
    CompareBar,
    Portrait,
    Image,
    Modal,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiSceneNode {
    pub id: UiNodeId,
    pub parent: Option<UiNodeId>,
    pub kind: UiNodeKind,
    pub label: String,
    pub rect_px: UiRect,
    pub layer: i32,
    pub modal: bool,
    pub state: UiStateMask,
    pub clip: Option<UiRect>,
    pub fill_rgba: [f32; 4],
    pub border_rgba: [f32; 4],
    pub border_px: f32,
    pub radius_px: f32,
    pub image: Option<UiImageRef>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiChartSlot {
    pub node_id: UiNodeId,
    pub rect_px: UiRect,
    pub layer: i32,
    pub labeled_lttb: bool,
    pub segments: Vec<[f32; 4]>,
    pub colors: Vec<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiPortraitSlot {
    pub node_id: UiNodeId,
    pub tile: u8,
    pub edge_px: u16,
    pub rect_px: UiRect,
    pub corner_radius_px: f32,
    pub layer: i32,
}

/// Live resolved UI geometry and focus state exposed by `ui_tree(view=resolved)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolvedUiSnapshotNode {
    pub id: UiNodeId,
    pub visual_rect: UiRect,
    pub hit_rect: UiRect,
    pub layer: i32,
    pub modal_floor: i32,
    pub focused: bool,
    pub fate_ordinal: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiResolvedSnapshot {
    pub modal_floor: i32,
    pub focused_node: Option<UiNodeId>,
    pub nodes: Vec<ResolvedUiSnapshotNode>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiScene {
    pub canvas_size: [f32; 2],
    pub dpi_scale: f32,
    pub nodes: Vec<UiSceneNode>,
    pub charts: Vec<UiChartSlot>,
    pub portraits: Vec<UiPortraitSlot>,
    pub resolved: UiResolvedSnapshot,
}

impl UiScene {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.charts.is_empty() && self.portraits.is_empty()
    }

    pub fn resolved_snapshot(&self) -> &UiResolvedSnapshot {
        &self.resolved
    }
}
