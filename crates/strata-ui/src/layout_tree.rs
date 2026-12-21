//! Private `taffy = "=0.17.0"` layout adapter (`[SPEC-ORG-41]`).

use alloc::{string::String, vec::Vec};
use core::{iter::Copied, slice::Iter};
use serde::{Deserialize, Serialize};
use taffy::geometry::{Rect, Size};
use taffy::style::{Dimension, FlexDirection, LengthPercentage, LengthPercentageAuto, Position};
use taffy::style_helpers::evenly_sized_tracks;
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
    /// Left, top, right, bottom, matching layout::Padding.
    pub padding_px: [f32; 4],
    /// Left, top, right, bottom. Negative margins are permitted.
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
}

#[derive(Default)]
struct LayoutNode {
    ui_id: UiNodeId,
    children: Vec<NodeId>,
    hoisted: Vec<NodeId>,
    style: Style,
    cache: Cache,
    unrounded: Layout,
    rounded: UiRect,
    parent: Option<NodeId>,
    measured: [f32; 2],
}

fn clean_f32(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn extent(value: f32) -> f32 {
    clean_f32(value).max(0.0)
}

fn edges<T>([left, top, right, bottom]: [T; 4]) -> Rect<T> {
    Rect {
        left,
        top,
        right,
        bottom,
    }
}

fn layout_style(style: LayoutStyle) -> Style {
    let dimension =
        |px: Option<f32>| px.map_or_else(Dimension::auto, |v| Dimension::length(extent(v)));
    let gap = LengthPercentage::length(extent(style.gap_px));
    let tracks = |count| {
        if style.display == LayoutDisplay::Grid && count > 0 {
            evenly_sized_tracks(count)
        } else {
            Vec::new()
        }
    };
    Style {
        display: match style.display {
            LayoutDisplay::Flex => Display::Flex,
            LayoutDisplay::Grid => Display::Grid,
            LayoutDisplay::None => Display::None,
        },
        position: if style.absolute {
            Position::Absolute
        } else {
            Position::Relative
        },
        size: Size {
            width: dimension(style.width_px),
            height: dimension(style.height_px),
        },
        min_size: Size {
            width: LengthPercentageAuto::length(extent(style.min_width_px)),
            height: LengthPercentageAuto::length(extent(style.min_height_px)),
        },
        flex_direction: match style.direction {
            LayoutDirection::Row => FlexDirection::Row,
            LayoutDirection::Column => FlexDirection::Column,
        },
        flex_grow: extent(style.flex_grow),
        flex_shrink: extent(style.flex_shrink),
        gap: Size {
            width: gap,
            height: gap,
        },
        padding: edges(
            style
                .padding_px
                .map(|v| LengthPercentage::length(extent(v))),
        ),
        margin: edges(
            style
                .margin_px
                .map(|v| LengthPercentageAuto::length(clean_f32(v))),
        ),
        grid_template_columns: tracks(style.grid_columns),
        grid_template_rows: tracks(style.grid_rows),
        ..Style::default()
    }
}

#[derive(Default)]
pub struct UiLayoutTree {
    nodes: Vec<LayoutNode>,
    by_id: Vec<(UiNodeId, NodeId)>,
}

impl UiLayoutTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    fn lookup(&self, id: UiNodeId) -> Result<NodeId, LayoutError> {
        self.by_id
            .binary_search_by_key(&id, |pair| pair.0)
            .map(|i| self.by_id[i].1)
            .map_err(|_| LayoutError::InvalidNode(id))
    }

    fn invalidate(&mut self, mut id: NodeId) {
        loop {
            let node = &mut self.nodes[usize::from(id)];
            node.cache.clear();
            match node.parent {
                Some(parent) => id = parent,
                None => break,
            }
        }
    }

    /// Adding an existing ID updates its style without changing its children.
    pub fn add_node(&mut self, ui_id: UiNodeId, style: LayoutStyle) -> UiNodeId {
        let style = layout_style(style);
        match self.by_id.binary_search_by_key(&ui_id, |pair| pair.0) {
            Ok(pos) => {
                let id = self.by_id[pos].1;
                self.nodes[usize::from(id)].style = style;
                self.invalidate(id);
            }
            Err(pos) => {
                self.by_id
                    .insert(pos, (ui_id, NodeId::from(self.nodes.len())));
                self.nodes.push(LayoutNode {
                    ui_id,
                    style,
                    ..LayoutNode::default()
                });
            }
        }
        ui_id
    }

    /// Replaces the children atomically. Detach a child before reparenting it.
    pub fn set_children(
        &mut self,
        parent: UiNodeId,
        children: &[UiNodeId],
    ) -> Result<(), LayoutError> {
        let id = self.lookup(parent)?;
        let index = usize::from(id);
        let mut mapped = Vec::with_capacity(children.len());
        let mut sorted = children.to_vec();
        sorted.sort_unstable();
        if let Some(pair) = sorted.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(LayoutError::InvalidNode(pair[0]));
        }
        for &child in children {
            let child_id = self.lookup(child)?;
            let owner = self.nodes[usize::from(child_id)].parent;
            if owner.is_some_and(|p| p != id) {
                return Err(LayoutError::InvalidNode(child));
            }
            mapped.push(child_id);
        }
        let mut ancestor = Some(id);
        while let Some(current) = ancestor {
            let node = &self.nodes[usize::from(current)];
            if sorted.binary_search(&node.ui_id).is_ok() {
                return Err(LayoutError::InvalidNode(node.ui_id));
            }
            ancestor = node.parent;
        }
        for child in core::mem::take(&mut self.nodes[index].children) {
            self.nodes[usize::from(child)].parent = None;
        }
        for &child in &mapped {
            self.nodes[usize::from(child)].parent = Some(id);
        }
        self.nodes[index].children = mapped;
        self.invalidate(id);
        Ok(())
    }

    /// Supplies a leaf's intrinsic content size before padding.
    pub fn set_measured_size(
        &mut self,
        node: UiNodeId,
        size_px: [f32; 2],
    ) -> Result<(), LayoutError> {
        let id = self.lookup(node)?;
        let measured = size_px.map(extent);
        let slot = &mut self.nodes[usize::from(id)];
        if slot.measured != measured {
            slot.measured = measured;
            self.invalidate(id);
        }
        Ok(())
    }

    pub fn compute(&mut self, root: UiNodeId, viewport_px: [f32; 2]) -> Result<(), LayoutError> {
        if self.nodes.is_empty() {
            return Err(LayoutError::EmptyTree);
        }
        let root = self.lookup(root)?;
        if let Some(parent) = self.nodes[usize::from(root)].parent {
            self.invalidate(parent);
        }
        let [width, height] = viewport_px.map(extent).map(AvailableSpace::Definite);
        let mut tree = LayoutAdapter {
            nodes: &mut self.nodes,
            root,
        };
        compute_root_layout(&mut tree, root, Size { width, height });
        round_layout(&mut tree, root);
        Ok(())
    }

    /// Pixel-rounded coordinates relative to the canvas, including ancestor offsets.
    pub fn layout_rect(&self, node: UiNodeId) -> Option<UiRect> {
        let id = self.lookup(node).ok()?;
        Some(self.nodes[usize::from(id)].rounded)
    }

    pub fn clear_cache(&mut self) {
        for node in &mut self.nodes {
            node.cache.clear();
        }
    }

    pub fn debug_layout_stub(&mut self, viewport_px: [f32; 2]) -> Result<(), LayoutError> {
        let root = self.nodes.first().ok_or(LayoutError::EmptyTree)?.ui_id;
        self.compute(root, viewport_px)
    }
}

struct LayoutAdapter<'a> {
    nodes: &'a mut [LayoutNode],
    root: NodeId,
}

impl LayoutAdapter<'_> {
    fn hide(&mut self, id: NodeId) -> LayoutOutput {
        let node = &mut self.nodes[usize::from(id)];
        node.rounded = UiRect::default();
        node.hoisted.clear();
        compute_hidden_layout(self, id)
    }

    fn style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
}

impl TraversePartialTree for LayoutAdapter<'_> {
    type ChildIter<'a>
        = Copied<Iter<'a, NodeId>>
    where
        Self: 'a;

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

impl TraverseTree for LayoutAdapter<'_> {}

impl LayoutPartialTree for LayoutAdapter<'_> {
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn set_unrounded_layout(&mut self, id: NodeId, layout: &Layout) {
        self.nodes[usize::from(id)].unrounded = *layout;
    }

    fn compute_child_layout(&mut self, id: NodeId, input: LayoutInput) -> LayoutOutput {
        if input.run_mode == RunMode::PerformHiddenLayout {
            return self.hide(id);
        }
        compute_cached_layout(self, id, input, |tree, id, input| {
            let mut output = match tree.style(id).display {
                Display::None => return tree.hide(id),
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

impl LayoutContainingBlock for LayoutAdapter<'_> {
    type OofItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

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

impl CacheTree for LayoutAdapter<'_> {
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

impl LayoutFlexboxContainer for LayoutAdapter<'_> {
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn get_flexbox_child_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }
}

impl LayoutGridContainer for LayoutAdapter<'_> {
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }

    fn get_grid_child_style(&self, id: NodeId) -> &Style {
        self.style(id)
    }
}

impl RoundTree for LayoutAdapter<'_> {
    fn get_unrounded_layout(&self, id: NodeId) -> Layout {
        self.nodes[usize::from(id)].unrounded
    }

    fn set_final_layout(&mut self, id: NodeId, layout: &Layout) {
        let index = usize::from(id);
        let node = &self.nodes[index];
        if node.style.display == Display::None {
            return;
        }
        let origin = node
            .parent
            .filter(|_| id != self.root)
            .map(|p| self.nodes[usize::from(p)].rounded)
            .unwrap_or_default();
        self.nodes[index].rounded = UiRect::new(
            clean_f32(origin.x + layout.location.x),
            clean_f32(origin.y + layout.location.y),
            extent(layout.size.width),
            extent(layout.size.height),
        );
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
