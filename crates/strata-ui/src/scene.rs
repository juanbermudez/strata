//! Headless `UiScene` and resolved snapshot types (`[SPEC-ORG-40]`, Coldwave #8a).

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use core::cmp::Reverse;
use serde::{Deserialize, Serialize};

use crate::hit::{expand_hit_rect, MIN_HIT_SLOP_PX};
use crate::layout_tree::UiLayoutTree;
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiResolvedSnapshot {
    pub modal_floor: i32,
    pub focused_node: Option<UiNodeId>,
    pub nodes: Vec<ResolvedUiSnapshotNode>,
}

impl Default for UiResolvedSnapshot {
    fn default() -> Self {
        Self {
            modal_floor: i32::MIN,
            focused_node: None,
            nodes: Vec::new(),
        }
    }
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

    /// Applies canvas-space geometry, leaving manually positioned nodes alone.
    pub fn apply_layout_rects(&mut self, tree: &UiLayoutTree) {
        for node in &mut self.nodes {
            if let Some(rect) = tree.layout_rect(node.id) {
                node.rect_px = rect;
            }
        }
    }

    /// The floor is i32::MIN when no modal has visible area.
    /// Ordinals are in admission order, so the last admission per node wins.
    pub fn resolve_snapshot(
        &mut self,
        focused_node: Option<UiNodeId>,
        fate_ordinals: &[(UiNodeId, u64)],
    ) {
        let modal_floor = self
            .nodes
            .iter()
            .filter(|node| node.is_modal() && node.is_visible())
            .map(|node| node.layer)
            .max()
            .unwrap_or(i32::MIN);
        let mut ordinals = BTreeMap::new();
        for &(id, ordinal) in fate_ordinals {
            ordinals.insert(id, ordinal);
        }
        self.resolved.modal_floor = modal_floor;
        self.resolved.focused_node = focused_node;
        let nodes = &mut self.resolved.nodes;
        nodes.clear();
        nodes.extend(self.nodes.iter().map(|node| {
            let visual_rect = node.rect_px;
            let hit_rect = if matches!(node.kind, UiNodeKind::Button | UiNodeKind::TextInput)
                && node.is_visible()
            {
                expand_hit_rect(visual_rect, MIN_HIT_SLOP_PX)
            } else {
                visual_rect
            };
            ResolvedUiSnapshotNode {
                id: node.id,
                visual_rect,
                hit_rect,
                layer: node.layer,
                modal_floor,
                focused: focused_node == Some(node.id),
                fate_ordinal: ordinals.get(&node.id).copied(),
            }
        }));
        nodes.sort_unstable_by_key(|node| (Reverse(node.layer), node.id));
    }

    pub fn resolved_snapshot(&self) -> &UiResolvedSnapshot {
        &self.resolved
    }
}

impl UiSceneNode {
    pub(crate) fn is_modal(&self) -> bool {
        self.modal || self.kind == UiNodeKind::Modal
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.rect_px.w > 0.0
            && self.rect_px.h > 0.0
            && self.clip.is_none_or(|clip| clip.intersects(self.rect_px))
    }
}
