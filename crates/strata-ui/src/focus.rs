use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use strata_core::math::abs_f32;

use crate::behavior::UiKey;
use crate::fate::{UiFateKind, UiFateLog, emit_fate};
use crate::{ResolvedUiNode, UiNodeId, UiStateMask};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusLayer {
    pub layer_id: i32,
    pub modal: bool,
    pub return_to: Option<UiNodeId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusAction {
    #[default]
    None,
    Moved(UiNodeId),
    DismissedModal {
        layer_id: i32,
        returned_to: Option<UiNodeId>,
    },
    RejectedDisabled(UiNodeId),
    BlockedByModal {
        layer_id: i32,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FocusManager {
    layers: Vec<FocusLayer>,
    focused: Option<UiNodeId>,
    focus_visible: bool,
}

impl FocusManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn focused(&self) -> Option<UiNodeId> {
        self.focused
    }

    pub fn focus_visible_active(&self) -> bool {
        self.focus_visible && self.focused.is_some()
    }

    pub fn is_focus_visible(&self, id: UiNodeId) -> bool {
        self.focused == Some(id) && self.focus_visible
    }

    pub fn layers(&self) -> &[FocusLayer] {
        &self.layers
    }

    pub fn active_layer(&self) -> Option<FocusLayer> {
        self.layers.last().copied()
    }

    pub fn active_modal_layer(&self) -> Option<FocusLayer> {
        self.layers.iter().rev().find(|l| l.modal).copied()
    }

    pub fn push_layer(&mut self, mut layer: FocusLayer) {
        if layer.return_to.is_none() {
            layer.return_to = self.focused;
        }
        self.layers.push(layer);
    }

    pub fn push_modal(&mut self, layer_id: i32) {
        self.push_layer(FocusLayer {
            layer_id,
            modal: true,
            return_to: self.focused,
        });
    }

    pub fn pop_layer(&mut self) -> Option<FocusLayer> {
        let popped = self.layers.pop()?;
        if let Some(target) = popped.return_to {
            self.focused = Some(target);
        }
        Some(popped)
    }

    pub fn clear_focus(&mut self) {
        self.focused = None;
        self.focus_visible = false;
    }

    pub fn restore_focus(&mut self, target: UiNodeId, visible: bool) {
        self.focused = Some(target);
        self.focus_visible = visible;
    }

    fn effective_modal_floor(&self, nodes: &[ResolvedUiNode]) -> Option<i32> {
        let stack_modal = self.active_modal_layer().map(|l| l.layer_id);
        let node_modal = nodes.iter().filter(|n| n.modal).map(|n| n.layer).max();
        match (stack_modal, node_modal) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn set_focus_internal(
        &mut self,
        id: UiNodeId,
        nodes: &[ResolvedUiNode],
        visible: bool,
        fates: Option<&mut UiFateLog>,
    ) -> FocusAction {
        let Some(target) = nodes.iter().find(|n| n.id == id) else {
            return FocusAction::None;
        };
        if let Some(floor) = self.effective_modal_floor(nodes) {
            if target.layer < floor {
                emit_fate(fates, id, floor, UiFateKind::TrapBlockedLowerLayer);
                return FocusAction::BlockedByModal { layer_id: floor };
            }
        }
        if target.state.contains(UiStateMask::DISABLED) {
            emit_fate(fates, id, target.layer, UiFateKind::FocusRejectedDisabled);
            return FocusAction::RejectedDisabled(id);
        }
        self.focused = Some(id);
        self.focus_visible = visible;
        FocusAction::Moved(id)
    }

    pub fn focus_by_pointer(
        &mut self,
        id: UiNodeId,
        nodes: &[ResolvedUiNode],
        fates: Option<&mut UiFateLog>,
    ) -> FocusAction {
        self.set_focus_internal(id, nodes, false, fates)
    }

    pub fn focus_by_keyboard(
        &mut self,
        id: UiNodeId,
        nodes: &[ResolvedUiNode],
        fates: Option<&mut UiFateLog>,
    ) -> FocusAction {
        self.set_focus_internal(id, nodes, true, fates)
    }

    fn eligible_nodes<'a>(&self, nodes: &'a [ResolvedUiNode]) -> Vec<&'a ResolvedUiNode> {
        let modal_floor = self.effective_modal_floor(nodes);
        nodes
            .iter()
            .filter(|n| {
                if n.state.contains(UiStateMask::DISABLED) {
                    return false;
                }
                if let Some(floor) = modal_floor {
                    if n.layer < floor {
                        return false;
                    }
                }
                true
            })
            .collect()
    }

    pub fn handle_key(
        &mut self,
        key: UiKey,
        nodes: &[ResolvedUiNode],
        fates: Option<&mut UiFateLog>,
    ) -> FocusAction {
        match key {
            UiKey::Tab | UiKey::BackTab => {
                let eligible = self.eligible_nodes(nodes);
                if eligible.is_empty() {
                    return FocusAction::None;
                }
                let forward = key == UiKey::Tab;
                let next_idx = match self
                    .focused
                    .and_then(|cur| eligible.iter().position(|n| n.id == cur))
                {
                    Some(idx) if forward => (idx + 1) % eligible.len(),
                    Some(idx) => (idx + eligible.len() - 1) % eligible.len(),
                    None if forward => 0,
                    None => eligible.len() - 1,
                };
                let target = eligible[next_idx].id;
                self.focused = Some(target);
                self.focus_visible = true;
                FocusAction::Moved(target)
            }
            UiKey::ArrowLeft | UiKey::ArrowRight | UiKey::ArrowUp | UiKey::ArrowDown => {
                let eligible = self.eligible_nodes(nodes);
                if eligible.is_empty() {
                    return FocusAction::None;
                }
                let Some(current) = self
                    .focused
                    .and_then(|cur| eligible.iter().copied().find(|n| n.id == cur))
                else {
                    let target = eligible[0].id;
                    self.focused = Some(target);
                    self.focus_visible = true;
                    return FocusAction::Moved(target);
                };

                let origin = current.visual_rect.center();
                let mut best: Option<(f32, u32, UiNodeId)> = None;
                for candidate in eligible {
                    if candidate.id == current.id {
                        continue;
                    }
                    let pt = candidate.visual_rect.center();
                    let dx = pt[0] - origin[0];
                    let dy = pt[1] - origin[1];
                    let (primary, cross) = match key {
                        UiKey::ArrowLeft if dx < -0.5 => (-dx, abs_f32(dy)),
                        UiKey::ArrowRight if dx > 0.5 => (dx, abs_f32(dy)),
                        UiKey::ArrowUp if dy < -0.5 => (-dy, abs_f32(dx)),
                        UiKey::ArrowDown if dy > 0.5 => (dy, abs_f32(dx)),
                        _ => continue,
                    };
                    let score = primary + 2.0 * cross;
                    match best {
                        None => best = Some((score, candidate.id.0, candidate.id)),
                        Some((best_score, best_raw, _)) => {
                            if score < best_score
                                || (score == best_score && candidate.id.0 < best_raw)
                            {
                                best = Some((score, candidate.id.0, candidate.id));
                            }
                        }
                    }
                }
                if let Some((_, _, target)) = best {
                    self.focused = Some(target);
                    self.focus_visible = true;
                    FocusAction::Moved(target)
                } else {
                    FocusAction::None
                }
            }
            UiKey::Escape => {
                let Some(top) = self.layers.last().copied() else {
                    return FocusAction::None;
                };
                let esc_node = nodes
                    .iter()
                    .find(|n| n.layer == top.layer_id && n.has_close_escape);
                let has_layer_nodes = nodes.iter().any(|n| n.layer == top.layer_id);
                if has_layer_nodes && esc_node.is_none() {
                    return FocusAction::BlockedByModal {
                        layer_id: top.layer_id,
                    };
                }
                let popped = self.pop_layer().unwrap_or(top);
                if let Some(target) = popped.return_to {
                    self.focus_visible = true;
                    self.focused = Some(target);
                }
                let emitter = esc_node.map(|n| n.id).unwrap_or(UiNodeId(0));
                emit_fate(fates, emitter, popped.layer_id, UiFateKind::ModalDismissed);
                FocusAction::DismissedModal {
                    layer_id: popped.layer_id,
                    returned_to: popped.return_to,
                }
            }
            _ => FocusAction::None,
        }
    }

    pub fn apply_focus_mask(&self, nodes: &mut [ResolvedUiNode]) {
        for node in nodes {
            if self.is_focus_visible(node.id) {
                node.state = node.state.union(UiStateMask::FOCUS_VISIBLE);
            } else {
                node.state = node.state.without(UiStateMask::FOCUS_VISIBLE);
            }
        }
    }
}
