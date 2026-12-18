use alloc::vec::Vec;

use crate::behavior::{BehaviorDispatch, StateFlags, UiEvent, UiKey, build_state_mask};
use crate::fate::{UiFateKind, UiFateLog, emit_fate};
use crate::focus::{FocusAction, FocusLayer, FocusManager};
use crate::layout::{Anchor, layout_anchored};
use crate::{ResolvedUiNode, UiNodeId, UiRect, UiStateMask};

pub const MIN_MODAL_LAYER_ID: i32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogBehavior {
    pub id: UiNodeId,
    pub layer_id: i32,
    pub open: bool,
    pub close_on_escape: bool,
}

impl DialogBehavior {
    pub const fn new(id: UiNodeId, layer_id: i32, close_on_escape: bool) -> Self {
        let enforced_layer = if layer_id < MIN_MODAL_LAYER_ID {
            MIN_MODAL_LAYER_ID
        } else {
            layer_id
        };
        Self {
            id,
            layer_id: enforced_layer,
            open: false,
            close_on_escape,
        }
    }

    pub const fn try_new(id: UiNodeId, layer_id: i32, close_on_escape: bool) -> Option<Self> {
        if layer_id < MIN_MODAL_LAYER_ID {
            None
        } else {
            Some(Self::new(id, layer_id, close_on_escape))
        }
    }

    pub fn open(&mut self, focus: &mut FocusManager) {
        if self.layer_id < MIN_MODAL_LAYER_ID {
            self.layer_id = MIN_MODAL_LAYER_ID;
        }
        if !self.open {
            self.open = true;
            focus.push_layer(FocusLayer {
                layer_id: self.layer_id,
                modal: true,
                return_to: focus.focused(),
            });
        }
    }

    pub fn close(&mut self, focus: &mut FocusManager, fates: Option<&mut UiFateLog>) {
        if self.open {
            self.open = false;
            focus.pop_layer();
            if let Some(log) = fates {
                log.push(self.id, self.layer_id, UiFateKind::ModalDismissed);
            }
        }
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            expanded: self.open,
            ..StateFlags::default()
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        dialog_bounds: UiRect,
        focus: &mut FocusManager,
        nodes: &[ResolvedUiNode],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        if !self.open {
            return BehaviorDispatch::ignored();
        }
        match event {
            UiEvent::KeyDown(UiKey::Escape) => {
                if self.close_on_escape {
                    self.close(focus, fates);
                    if let Some(restored) = focus.focused() {
                        focus.restore_focus(restored, true);
                    }
                } else {
                    emit_fate(fates, self.id, self.layer_id, UiFateKind::TrapBlockedLowerLayer);
                }
                BehaviorDispatch::consumed()
            }
            UiEvent::KeyDown(key @ (UiKey::Tab | UiKey::BackTab)) => {
                let _ = focus.handle_key(key, nodes, fates);
                BehaviorDispatch::consumed()
            }
            UiEvent::KeyDown(_) | UiEvent::KeyUp(_) => {
                emit_fate(fates, self.id, self.layer_id, UiFateKind::TrapBlockedLowerLayer);
                BehaviorDispatch::consumed()
            }
            UiEvent::PointerDown { x, y, .. } => {
                if !dialog_bounds.contains(x, y) {
                    emit_fate(fates, self.id, self.layer_id, UiFateKind::TrapBlockedLowerLayer);
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModalLayerBehavior {
    pub dialog: DialogBehavior,
}

impl ModalLayerBehavior {
    pub const fn new(id: UiNodeId, layer_id: i32, close_on_escape: bool) -> Self {
        Self {
            dialog: DialogBehavior::new(id, layer_id, close_on_escape),
        }
    }

    pub const fn try_new(id: UiNodeId, layer_id: i32, close_on_escape: bool) -> Option<Self> {
        match DialogBehavior::try_new(id, layer_id, close_on_escape) {
            Some(dialog) => Some(Self { dialog }),
            None => None,
        }
    }

    pub const fn layer_id(&self) -> i32 {
        self.dialog.layer_id
    }

    pub const fn is_open(&self) -> bool {
        self.dialog.open
    }

    pub fn open(&mut self, focus: &mut FocusManager) {
        self.dialog.open(focus);
    }

    pub fn close(&mut self, focus: &mut FocusManager, fates: Option<&mut UiFateLog>) {
        self.dialog.close(focus, fates);
    }

    pub fn state_mask(&self) -> UiStateMask {
        self.dialog.state_mask()
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        modal_bounds: UiRect,
        focus: &mut FocusManager,
        nodes: &[ResolvedUiNode],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        self.dialog
            .handle_event(event, modal_bounds, focus, nodes, fates)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawerBehavior {
    pub dialog: DialogBehavior,
}

impl DrawerBehavior {
    pub const fn new(id: UiNodeId, layer_id: i32, close_on_escape: bool) -> Self {
        Self {
            dialog: DialogBehavior::new(id, layer_id, close_on_escape),
        }
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        drawer_bounds: UiRect,
        focus: &mut FocusManager,
        nodes: &[ResolvedUiNode],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        if let UiEvent::KeyDown(UiKey::CommandPalette) = event {
            if self.dialog.open {
                self.dialog.close(focus, fates);
            } else {
                self.dialog.open(focus);
            }
            return BehaviorDispatch::consumed();
        }
        self.dialog
            .handle_event(event, drawer_bounds, focus, nodes, fates)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopoverBehavior {
    pub id: UiNodeId,
    pub layer_id: i32,
    pub anchor: Anchor,
    pub offset: [f32; 2],
    pub open: bool,
    pub return_to: Option<UiNodeId>,
    pub last_return_to: Option<UiNodeId>,
}

impl PopoverBehavior {
    pub const fn new(id: UiNodeId, layer_id: i32, anchor: Anchor) -> Self {
        Self {
            id,
            layer_id,
            anchor,
            offset: [0.0, 4.0],
            open: false,
            return_to: None,
            last_return_to: None,
        }
    }

    pub fn open(&mut self, origin: Option<UiNodeId>) {
        self.open = true;
        self.return_to = origin;
        self.last_return_to = None;
    }

    pub fn close(&mut self, fates: Option<&mut UiFateLog>) -> Option<UiNodeId> {
        if !self.open {
            return None;
        }
        self.open = false;
        if let Some(log) = fates {
            log.push(self.id, self.layer_id, UiFateKind::ModalDismissed);
        }
        let target = self.return_to.take();
        self.last_return_to = target;
        target
    }

    pub fn compute_rect(
        &self,
        anchor_rect: UiRect,
        popup_size: [f32; 2],
        viewport: UiRect,
        margin: f32,
    ) -> UiRect {
        layout_anchored(
            anchor_rect,
            popup_size,
            self.anchor,
            self.offset,
            viewport,
            margin,
        )
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            expanded: self.open,
            ..StateFlags::default()
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        popup_rect: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        if !self.open {
            return BehaviorDispatch::ignored();
        }
        match event {
            UiEvent::KeyDown(UiKey::Escape) => {
                let _ = self.close(fates);
                BehaviorDispatch::consumed()
            }
            UiEvent::PointerDown { x, y, .. } => {
                if !popup_rect.contains(x, y) {
                    let _ = self.close(fates);
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::consumed()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }

    pub fn handle_event_with_focus(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        focus: &mut FocusManager,
        fates: &mut UiFateLog,
    ) -> BehaviorDispatch {
        if !self.open {
            return BehaviorDispatch::ignored();
        }
        match event {
            UiEvent::KeyDown(UiKey::Escape) => {
                if let Some(target) = self.close(Some(fates)) {
                    focus.restore_focus(target, true);
                }
                BehaviorDispatch::consumed()
            }
            UiEvent::PointerDown { x, y, .. } => {
                if !bounds.contains(x, y) {
                    if let Some(target) = self.close(Some(fates)) {
                        focus.restore_focus(target, true);
                    }
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::consumed()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatingPickerBehavior {
    pub popover: PopoverBehavior,
}

impl FloatingPickerBehavior {
    pub const fn new(id: UiNodeId, layer_id: i32, anchor: Anchor) -> Self {
        Self {
            popover: PopoverBehavior::new(id, layer_id, anchor),
        }
    }

    pub fn open(&mut self, origin: Option<UiNodeId>) {
        self.popover.open(origin);
    }

    pub fn close(&mut self, fates: Option<&mut UiFateLog>) -> Option<UiNodeId> {
        self.popover.close(fates)
    }

    pub const fn is_open(&self) -> bool {
        self.popover.open
    }

    pub const fn last_return_to(&self) -> Option<UiNodeId> {
        self.popover.last_return_to
    }

    pub fn compute_rect(
        &self,
        anchor_rect: UiRect,
        popup_size: [f32; 2],
        viewport: UiRect,
        margin: f32,
    ) -> UiRect {
        self.popover
            .compute_rect(anchor_rect, popup_size, viewport, margin)
    }

    pub fn state_mask(&self) -> UiStateMask {
        self.popover.state_mask()
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        popup_rect: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        self.popover.handle_event(event, popup_rect, fates)
    }

    pub fn handle_event_with_focus(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        focus: &mut FocusManager,
        fates: &mut UiFateLog,
    ) -> BehaviorDispatch {
        self.popover
            .handle_event_with_focus(event, bounds, focus, fates)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooltipBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub dwell_ms: u32,
    pub elapsed_ms: u32,
    pub armed: bool,
    pub visible: bool,
    pub hovered: bool,
    pub focused: bool,
    suppressed_hover: bool,
}

impl TooltipBehavior {
    pub const fn new(id: UiNodeId, layer: i32, dwell_ms: u32) -> Self {
        Self {
            id,
            layer,
            dwell_ms,
            elapsed_ms: 0,
            armed: false,
            visible: false,
            hovered: false,
            focused: false,
            suppressed_hover: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        if focused {
            if !self.visible {
                self.armed = true;
                self.elapsed_ms = 0;
            }
        } else if !self.hovered || self.suppressed_hover {
            self.hide();
        }
    }

    pub fn hide(&mut self) {
        self.armed = false;
        self.visible = false;
        self.elapsed_ms = 0;
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focused,
            expanded: self.visible,
            ..StateFlags::default()
        })
    }

    pub fn handle_event(&mut self, event: UiEvent, anchor_bounds: UiRect) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                let inside = anchor_bounds.contains(x, y);
                if inside && !self.hovered {
                    self.hovered = true;
                    if !self.visible && !self.suppressed_hover {
                        self.armed = true;
                        self.elapsed_ms = 0;
                    }
                } else if !inside {
                    self.suppressed_hover = false;
                    if self.hovered {
                        self.hovered = false;
                        if !self.focused {
                            self.hide();
                        }
                    }
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { .. } | UiEvent::KeyDown(UiKey::Escape) => {
                if self.hovered {
                    self.suppressed_hover = true;
                }
                if self.visible || self.armed {
                    self.hide();
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::Tick { dt_ms } => {
                if self.armed && !self.visible {
                    self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
                    if self.elapsed_ms >= self.dwell_ms {
                        self.visible = true;
                        self.armed = false;
                    }
                }
                BehaviorDispatch::ignored()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToastItem {
    pub id: UiNodeId,
    pub ttl_ms: u32,
    pub remaining_ms: u32,
    pub state: UiStateMask,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastQueueBehavior {
    pub layer: i32,
    pub capacity: usize,
    items: Vec<ToastItem>,
}

impl ToastQueueBehavior {
    pub fn new(layer: i32, capacity: usize) -> Self {
        Self {
            layer,
            capacity: capacity.max(1),
            items: Vec::new(),
        }
    }

    pub fn items(&self) -> &[ToastItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, id: UiNodeId, ttl_ms: u32, state: UiStateMask) -> Option<UiNodeId> {
        let evicted = if self.items.len() >= self.capacity {
            Some(self.items.remove(0).id)
        } else {
            None
        };
        self.items.push(ToastItem {
            id,
            ttl_ms,
            remaining_ms: ttl_ms,
            state,
        });
        evicted
    }

    pub fn dismiss(&mut self, id: UiNodeId, fates: Option<&mut UiFateLog>) -> bool {
        if let Some(pos) = self.items.iter().position(|item| item.id == id) {
            self.items.remove(pos);
            if let Some(log) = fates {
                log.push(id, self.layer, UiFateKind::ModalDismissed);
            }
            true
        } else {
            false
        }
    }

    pub fn tick(&mut self, dt_ms: u32, mut fates: Option<&mut UiFateLog>) -> Vec<UiNodeId> {
        let mut expired = Vec::new();
        let mut kept = Vec::with_capacity(self.items.len());
        for mut item in self.items.drain(..) {
            item.remaining_ms = item.remaining_ms.saturating_sub(dt_ms);
            if item.remaining_ms == 0 {
                expired.push(item.id);
                if let Some(log) = fates.as_deref_mut() {
                    log.push(item.id, self.layer, UiFateKind::ToastExpired);
                }
            } else {
                kept.push(item);
            }
        }
        self.items = kept;
        expired
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::Tick { dt_ms } => {
                let expired = self.tick(dt_ms, fates);
                if expired.is_empty() {
                    BehaviorDispatch::ignored()
                } else {
                    BehaviorDispatch::consumed()
                }
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

pub fn restore_focus_from_popover(
    popover: &mut PopoverBehavior,
    focus: &mut FocusManager,
    nodes: &[ResolvedUiNode],
    fates: Option<&mut UiFateLog>,
) -> FocusAction {
    let target = if popover.open {
        let closed = popover.close(fates);
        popover.last_return_to = None;
        closed
    } else {
        popover.last_return_to.take()
    };
    if let Some(node) = target {
        focus.focus_by_keyboard(node, nodes, None)
    } else {
        FocusAction::None
    }
}

pub fn restore_focus_from_floating_picker(
    picker: &mut FloatingPickerBehavior,
    focus: &mut FocusManager,
    nodes: &[ResolvedUiNode],
    fates: Option<&mut UiFateLog>,
) -> FocusAction {
    restore_focus_from_popover(&mut picker.popover, focus, nodes, fates)
}
