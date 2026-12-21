//! Accessibility tree and JSON diff wire contract (`[SPEC-ORG-44]`).

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use serde::{Deserialize, Serialize};

use crate::scene::{UiNodeKind, UiScene};
use crate::{UiNodeId, UiRect, UiStateMask};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiA11yRole {
    #[default]
    GenericContainer,
    Window,
    Region,
    Button,
    StaticText,
    TextInput,
    Table,
    Row,
    Cell,
    Image,
    Dialog,
    LiveRegion,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiA11yNode {
    pub id: UiNodeId,
    pub parent: Option<UiNodeId>,
    pub role: UiA11yRole,
    pub name: String,
    pub value: Option<String>,
    pub rect_px: UiRect,
    pub layer: i32,
    pub disabled: bool,
    pub focused: bool,
    pub modal: bool,
    pub live_polite: bool,
    pub children: Vec<UiNodeId>,
    pub table_rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UiA11yPatch {
    Upsert { node: UiA11yNode },
    Remove { id: UiNodeId },
    Focus { id: Option<UiNodeId> },
    Announce { text: String, assertive: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiA11yDiff {
    pub revision: u64,
    pub patches: Vec<UiA11yPatch>,
}

impl UiA11yDiff {
    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }
}

/// Mirrors the visible nodes reachable above the resolved modal floor in scene order.
pub fn build_a11y_nodes(scene: &UiScene) -> Vec<UiA11yNode> {
    let snapshot = scene.resolved_snapshot();
    let mut nodes = Vec::new();
    let mut indices = BTreeMap::new();
    for node in &scene.nodes {
        if !node.is_visible() || node.layer < snapshot.modal_floor {
            continue;
        }
        let role = match node.kind {
            _ if node.is_modal() => UiA11yRole::Dialog,
            UiNodeKind::Button => UiA11yRole::Button,
            UiNodeKind::Label => UiA11yRole::StaticText,
            UiNodeKind::TextInput => UiA11yRole::TextInput,
            UiNodeKind::Panel => UiA11yRole::Region,
            UiNodeKind::Plot | UiNodeKind::Heatmap | UiNodeKind::CompareBar => UiA11yRole::Table,
            UiNodeKind::Portrait | UiNodeKind::Image => UiA11yRole::Image,
            _ => UiA11yRole::GenericContainer,
        };
        indices.insert(node.id, nodes.len());
        nodes.push(UiA11yNode {
            id: node.id,
            parent: node.parent,
            role,
            name: node.label.clone(),
            rect_px: node.rect_px,
            layer: node.layer,
            disabled: node.state.contains(UiStateMask::DISABLED),
            focused: snapshot.focused_node == Some(node.id),
            modal: node.is_modal(),
            ..UiA11yNode::default()
        });
    }
    for i in 0..nodes.len() {
        if let Some(&parent) = nodes[i].parent.and_then(|id| indices.get(&id)) {
            let child = nodes[i].id;
            nodes[parent].children.push(child);
        } else {
            nodes[i].parent = None;
        }
    }
    nodes
}

/// Emits changes in tree order, followed by a focus transition if needed.
pub fn build_a11y_diff(
    prev: &[UiA11yNode],
    next: &[UiA11yNode],
    focused: Option<UiNodeId>,
    revision: u64,
) -> UiA11yDiff {
    let mut old: BTreeMap<_, _> = prev.iter().map(|node| (node.id, node)).collect();
    let mut patches = Vec::new();
    for node in next {
        if old.remove(&node.id) != Some(node) {
            patches.push(UiA11yPatch::Upsert { node: node.clone() });
        }
    }
    patches.extend(old.into_keys().map(|id| UiA11yPatch::Remove { id }));
    let previous_focus = prev.iter().find(|node| node.focused).map(|node| node.id);
    if previous_focus != focused {
        patches.push(UiA11yPatch::Focus { id: focused });
    }
    UiA11yDiff { revision, patches }
}
