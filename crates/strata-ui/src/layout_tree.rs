//! Private `taffy = "=0.17.0"` layout adapter (`[SPEC-ORG-41]`).

use alloc::{string::String, vec::Vec};
use core::{iter::Copied, slice::Iter};
use serde::{Deserialize, Serialize};
use taffy::geometry::Size;
use taffy::tree::{LayoutInput, LayoutOutput};
use taffy::{
    compute_cached_layout, compute_flexbox_layout, compute_grid_layout, compute_hidden_layout,
    compute_leaf_layout, compute_oof_layout, compute_root_layout, round_layout, AvailableSpace,
    Cache, CacheTree, Display, Layout, LayoutContainingBlock, LayoutFlexboxContainer,
    LayoutGridContainer, LayoutPartialTree, NodeId, RoundTree, RunMode, Style, TraversePartialTree,
    TraverseTree,
};

use crate::{UiNodeId, UiRect};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutDisplay {
    #[default]
    Flex,
    Grid,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutDirection {
    #[default]
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutStyle {
    pub display: LayoutDisplay,
    pub direction: LayoutDirection,
    pub width_px: Option<f32>,
    pub height_px: Option<f32>,
    pub min_width_px: f32,
    pub min_height_px: f32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub gap_px: f32,
    pub padding_px: [f32; 4],
    pub margin_px: [f32; 4],
    pub grid_columns: u16,
    pub grid_rows: u16,
    pub absolute: bool,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            display: LayoutDisplay::Flex,
            direction: LayoutDirection::Row,
            width_px: None,
            height_px: None,
            min_width_px: 0.0,
            min_height_px: 0.0,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            gap_px: 0.0,
            padding_px: [0.0; 4],
            margin_px: [0.0; 4],
            grid_columns: 0,
            grid_rows: 0,
            absolute: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    EmptyTree,
    InvalidNode(UiNodeId),
    Unimplemented,
}

#[derive(Default)]
struct LayoutNode {
    ui_id: UiNodeId,
    children: Vec<NodeId>,
    hoisted: Vec<NodeId>,
    style: Style,
    cache: Cache,
    unrounded: Layout,
    rounded: Layout,
    measured: [f32; 2],
}

#[derive(Default)]
pub struct UiLayoutTree {
    nodes: Vec<LayoutNode>,
}

impl UiLayoutTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn add_node(&mut self, ui_id: UiNodeId, _style: LayoutStyle) -> UiNodeId {
        let index = self.nodes.len();
        self.nodes.push(LayoutNode {
            ui_id,
            ..LayoutNode::default()
        });
        let _ = index;
        ui_id
    }

    pub fn set_children(
        &mut self,
        parent: UiNodeId,
        children: &[UiNodeId],
    ) -> Result<(), LayoutError> {
        let Some(pos) = self.nodes.iter().position(|n| n.ui_id == parent) else {
            return Err(LayoutError::InvalidNode(parent));
        };
        let mut mapped = Vec::with_capacity(children.len());
        for &child in children {
            let Some(ci) = self.nodes.iter().position(|n| n.ui_id == child) else {
                return Err(LayoutError::InvalidNode(child));
            };
            mapped.push(NodeId::from(ci));
        }
        self.nodes[pos].children = mapped;
        Ok(())
    }

    pub fn compute(&mut self, _root: UiNodeId, _viewport_px: [f32; 2]) -> Result<(), LayoutError> {
        if self.nodes.is_empty() {
            return Err(LayoutError::EmptyTree);
        }
        Err(LayoutError::Unimplemented)
    }

    pub fn layout_rect(&self, node: UiNodeId) -> Option<UiRect> {
        self.nodes.iter().find(|n| n.ui_id == node).map(|n| {
            UiRect::new(
                n.rounded.location.x,
                n.rounded.location.y,
                n.rounded.size.width,
                n.rounded.size.height,
            )
        })
    }

    pub fn clear_cache(&mut self) {
        for node in &mut self.nodes {
            node.cache.clear();
        }
    }

    fn run_taffy_root(&mut self, root: NodeId, width: f32, height: f32) {
        let space = Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::Definite(height),
        };
        compute_root_layout(self, root, space);
        round_layout(self, root);
    }

    pub fn debug_layout_stub(&mut self, viewport_px: [f32; 2]) -> Result<(), LayoutError> {
        if self.nodes.is_empty() {
            return Err(LayoutError::EmptyTree);
        }
        self.run_taffy_root(NodeId::from(0_usize), viewport_px[0], viewport_px[1]);
        Ok(())
    }

    fn style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
}

impl TraversePartialTree for UiLayoutTree {
    type ChildIter<'a> = Copied<Iter<'a, NodeId>>;

    fn child_ids(&self, id: NodeId) -> Self::ChildIter<'_> {
        self.nodes[usize::from(id)].children.iter().copied()
    }

    fn child_count(&self, id: NodeId) -> usize {
        self.nodes[usize::from(id)].children.len()
    }

    fn get_child_id(&self, id: NodeId, index: usize) -> NodeId {
        self.nodes[usize::from(id)].children[index]
    }
}

impl TraverseTree for UiLayoutTree {}

impl LayoutPartialTree for UiLayoutTree {
    type CoreContainerStyle<'a> = &'a Style;
    type CustomIdent = String;

    fn get_core_container_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn set_unrounded_layout(&mut self, id: NodeId, layout: &Layout) {
        self.nodes[usize::from(id)].unrounded = *layout;
    }

    fn compute_child_layout(&mut self, id: NodeId, input: LayoutInput) -> LayoutOutput {
        compute_cached_layout(self, id, input, |tree, id, input| {
            let mut output = match tree.style(id).display {
                Display::None => return compute_hidden_layout(tree, id),
                _ if tree.child_count(id) == 0 => {
                    let measured = tree.nodes[usize::from(id)].measured;
                    compute_leaf_layout(
                        input,
                        tree.style(id),
                        |_, _| 0.0,
                        |_, _| Size {
                            width: measured[0],
                            height: measured[1],
                        },
                    )
                }
                Display::Flex => compute_flexbox_layout(tree, id, input),
                Display::Grid => compute_grid_layout(tree, id, input),
            };
            if input.run_mode == RunMode::PerformLayout {
                compute_oof_layout(tree, id, &mut output);
            }
            output
        })
    }
}

impl LayoutContainingBlock for UiLayoutTree {
    type OofItemStyle<'a> = &'a Style;

    fn get_oof_item_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn clear_hoisted_children(&mut self, id: NodeId) {
        self.nodes[usize::from(id)].hoisted.clear();
    }

    fn add_hoisted_children(&mut self, id: NodeId, children: &[NodeId]) {
        self.nodes[usize::from(id)]
            .hoisted
            .extend_from_slice(children);
    }
}

impl CacheTree for UiLayoutTree {
    fn cache_get(&self, id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.nodes[usize::from(id)].cache.get(input)
    }

    fn cache_store(&mut self, id: NodeId, input: &LayoutInput, output: LayoutOutput) {
        self.nodes[usize::from(id)].cache.store(input, output);
    }

    fn cache_clear(&mut self, id: NodeId) {
        self.nodes[usize::from(id)].cache.clear();
    }
}

impl LayoutFlexboxContainer for UiLayoutTree {
    type FlexboxContainerStyle<'a> = &'a Style;
    type FlexboxItemStyle<'a> = &'a Style;

    fn get_flexbox_container_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn get_flexbox_child_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }
}

impl LayoutGridContainer for UiLayoutTree {
    type GridContainerStyle<'a> = &'a Style;
    type GridItemStyle<'a> = &'a Style;

    fn get_grid_container_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn get_grid_child_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }
}

impl RoundTree for UiLayoutTree {
    fn get_unrounded_layout(&self, id: NodeId) -> Layout {
        self.nodes[usize::from(id)].unrounded
    }

    fn set_final_layout(&mut self, id: NodeId, layout: &Layout) {
        self.nodes[usize::from(id)].rounded = *layout;
    }

    fn is_out_of_flow(&self, id: NodeId) -> bool {
        self.style(id).position.is_out_of_flow()
    }

    fn hoisted_child_count(&self, id: NodeId) -> usize {
        self.nodes[usize::from(id)].hoisted.len()
    }

    fn get_hoisted_child_id(&self, id: NodeId, index: usize) -> NodeId {
        self.nodes[usize::from(id)].hoisted[index]
    }
}
