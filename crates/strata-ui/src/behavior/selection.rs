use alloc::vec;
use alloc::vec::Vec;

use crate::behavior::{BehaviorDispatch, StateFlags, UiEvent, UiKey, build_state_mask};
use crate::fate::{UiFateKind, UiFateLog, emit_fate};
use crate::{UiNodeId, UiRect, UiStateMask};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabsBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub count: usize,
    pub selected: usize,
    pub focused_index: usize,
    pub hovered_index: Option<usize>,
    pub wrap: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
}

impl TabsBehavior {
    pub fn new(id: UiNodeId, layer: i32, count: usize, wrap: bool) -> Self {
        Self {
            id,
            layer,
            count,
            selected: 0,
            focused_index: 0,
            hovered_index: None,
            wrap,
            focused: false,
            focus_visible: false,
            disabled: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
    }

    pub fn select(&mut self, index: usize) -> bool {
        if self.disabled || index >= self.count {
            return false;
        }
        let changed = self.selected != index;
        self.selected = index;
        self.focused_index = index;
        changed
    }

    pub fn tab_state_mask(&self, index: usize) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered_index == Some(index),
            focus_visible: self.focus_visible && self.focused_index == index,
            pressed: false,
            selected: self.selected == index,
            expanded: false,
            disabled: self.disabled,
            loading: false,
            invalid: false,
            success: false,
        })
    }

    fn move_index(&mut self, delta: isize) -> bool {
        if self.count == 0 {
            return false;
        }
        let cur = self.selected as isize;
        let last = (self.count - 1) as isize;
        let next = if self.wrap {
            (cur + delta).rem_euclid(self.count as isize) as usize
        } else {
            (cur + delta).clamp(0, last) as usize
        };
        let changed = next != self.selected;
        self.selected = next;
        self.focused_index = next;
        changed
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        tab_rects: &[UiRect],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                if self.disabled {
                    self.hovered_index = None;
                    return BehaviorDispatch::ignored();
                }
                self.hovered_index = tab_rects.iter().position(|r| r.contains(x, y));
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 {
                    return BehaviorDispatch::ignored();
                }
                let Some(idx) = tab_rects.iter().position(|r| r.contains(x, y)) else {
                    return BehaviorDispatch::ignored();
                };
                if idx >= self.count {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                self.focused = true;
                self.focus_visible = false;
                self.selected = idx;
                self.focused_index = idx;
                emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                BehaviorDispatch::activated(self.id)
            }
            UiEvent::KeyDown(key) => {
                if !self.focused {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                let delta = match key {
                    UiKey::ArrowLeft | UiKey::BumperLeft => Some(-1),
                    UiKey::ArrowRight | UiKey::BumperRight => Some(1),
                    _ => None,
                };
                if let Some(step) = delta {
                    self.focus_visible = true;
                    if self.move_index(step) {
                        emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                        return BehaviorDispatch::activated(self.id);
                    }
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentedSwitchBehavior {
    pub tabs: TabsBehavior,
}

impl SegmentedSwitchBehavior {
    pub fn new(id: UiNodeId, layer: i32, count: usize) -> Self {
        Self {
            tabs: TabsBehavior::new(id, layer, count, true),
        }
    }

    pub fn selected(&self) -> usize {
        self.tabs.selected
    }

    pub fn segment_state_mask(&self, index: usize) -> UiStateMask {
        self.tabs.tab_state_mask(index)
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        segment_rects: &[UiRect],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        self.tabs.handle_event(event, segment_rects, fates)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub option_count: usize,
    pub selected: Option<usize>,
    pub highlighted: usize,
    pub expanded: bool,
    pub hovered: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
    pub invalid: bool,
}

impl SelectBehavior {
    pub fn new(id: UiNodeId, layer: i32, option_count: usize) -> Self {
        Self {
            id,
            layer,
            option_count,
            selected: None,
            highlighted: 0,
            expanded: false,
            hovered: false,
            focused: false,
            focus_visible: false,
            disabled: false,
            invalid: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
    }

    pub fn open(&mut self) {
        if !self.disabled && self.option_count > 0 {
            self.expanded = true;
            self.highlighted = self
                .selected
                .unwrap_or(0)
                .min(self.option_count.saturating_sub(1));
        }
    }

    pub fn close(&mut self, fates: Option<&mut UiFateLog>) {
        if self.expanded {
            self.expanded = false;
            if let Some(log) = fates {
                log.push(self.id, self.layer, UiFateKind::MenuCanceled);
            }
        }
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focus_visible,
            pressed: false,
            selected: self.selected.is_some(),
            expanded: self.expanded,
            disabled: self.disabled,
            loading: false,
            invalid: self.invalid,
            success: false,
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        trigger_rect: UiRect,
        option_rects: &[UiRect],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                self.hovered = !self.disabled && trigger_rect.contains(x, y);
                if self.expanded {
                    if let Some(idx) = option_rects.iter().position(|r| r.contains(x, y)) {
                        if idx < self.option_count {
                            self.highlighted = idx;
                        }
                    }
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 {
                    return BehaviorDispatch::ignored();
                }
                if trigger_rect.contains(x, y) {
                    if self.disabled {
                        emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                        return BehaviorDispatch::consumed();
                    }
                    self.focused = true;
                    self.focus_visible = false;
                    if self.expanded {
                        self.close(fates);
                    } else {
                        self.open();
                    }
                    return BehaviorDispatch::consumed();
                }
                if self.expanded {
                    if let Some(idx) = option_rects.iter().position(|r| r.contains(x, y)) {
                        if idx < self.option_count {
                            self.selected = Some(idx);
                            self.highlighted = idx;
                            self.expanded = false;
                            emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                            return BehaviorDispatch::activated(self.id);
                        }
                    }
                    self.close(fates);
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::KeyDown(key) => {
                if !self.focused {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                if !self.expanded {
                    match key {
                        UiKey::Enter | UiKey::Space | UiKey::ArrowDown | UiKey::ArrowUp => {
                            self.focus_visible = true;
                            self.open();
                            return BehaviorDispatch::consumed();
                        }
                        _ => return BehaviorDispatch::ignored(),
                    }
                }
                match key {
                    UiKey::ArrowDown => {
                        if self.option_count > 0 {
                            self.highlighted = (self.highlighted + 1) % self.option_count;
                        }
                        self.focus_visible = true;
                        BehaviorDispatch::consumed()
                    }
                    UiKey::ArrowUp => {
                        if self.option_count > 0 {
                            self.highlighted =
                                (self.highlighted + self.option_count - 1) % self.option_count;
                        }
                        self.focus_visible = true;
                        BehaviorDispatch::consumed()
                    }
                    UiKey::Enter | UiKey::Space => {
                        if self.option_count > 0 {
                            self.selected = Some(self.highlighted);
                            self.expanded = false;
                            emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                            return BehaviorDispatch::activated(self.id);
                        }
                        self.expanded = false;
                        BehaviorDispatch::consumed()
                    }
                    UiKey::Escape => {
                        self.close(fates);
                        BehaviorDispatch::consumed()
                    }
                    _ => BehaviorDispatch::ignored(),
                }
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub items: Vec<UiNodeId>,
    pub disabled_items: Vec<bool>,
    pub focused_index: Option<usize>,
    pub expanded: bool,
}

impl MenuBehavior {
    pub fn new(id: UiNodeId, layer: i32, items: Vec<UiNodeId>) -> Self {
        let len = items.len();
        Self {
            id,
            layer,
            items,
            disabled_items: vec![false; len],
            focused_index: None,
            expanded: false,
        }
    }

    pub fn set_item_disabled(&mut self, index: usize, disabled: bool) {
        if let Some(slot) = self.disabled_items.get_mut(index) {
            *slot = disabled;
        }
    }

    fn is_item_disabled(&self, index: usize) -> bool {
        self.disabled_items.get(index).copied().unwrap_or(true)
    }

    fn first_enabled(&self) -> Option<usize> {
        (0..self.items.len()).find(|&i| !self.is_item_disabled(i))
    }

    fn step_focus(&mut self, forward: bool) {
        let len = self.items.len();
        if len == 0 {
            self.focused_index = None;
            return;
        }
        let start = match self.focused_index {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None if forward => 0,
            None => len - 1,
        };
        for offset in 0..len {
            let idx = if forward {
                (start + offset) % len
            } else {
                (start + len - (offset % len)) % len
            };
            if !self.is_item_disabled(idx) {
                self.focused_index = Some(idx);
                return;
            }
        }
        self.focused_index = None;
    }

    pub fn open(&mut self) {
        self.expanded = true;
        self.focused_index = self.first_enabled();
    }

    pub fn close(&mut self, fates: Option<&mut UiFateLog>) {
        if self.expanded {
            self.expanded = false;
            self.focused_index = None;
            if let Some(log) = fates {
                log.push(self.id, self.layer, UiFateKind::MenuCanceled);
            }
        }
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            expanded: self.expanded,
            ..StateFlags::default()
        })
    }

    pub fn item_state_mask(&self, index: usize) -> UiStateMask {
        build_state_mask(StateFlags {
            focus_visible: self.expanded && self.focused_index == Some(index),
            disabled: self.is_item_disabled(index),
            ..StateFlags::default()
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        item_rects: &[UiRect],
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        if !self.expanded {
            return BehaviorDispatch::ignored();
        }
        match event {
            UiEvent::PointerMove { x, y } => {
                if let Some(idx) = item_rects.iter().position(|r| r.contains(x, y)) {
                    if idx < self.items.len() && !self.is_item_disabled(idx) {
                        self.focused_index = Some(idx);
                    }
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 {
                    return BehaviorDispatch::ignored();
                }
                if let Some(idx) = item_rects.iter().position(|r| r.contains(x, y)) {
                    if idx < self.items.len() {
                        let item_id = self.items[idx];
                        if self.is_item_disabled(idx) {
                            emit_fate(fates, item_id, self.layer, UiFateKind::FocusRejectedDisabled);
                            return BehaviorDispatch::consumed();
                        }
                        self.expanded = false;
                        self.focused_index = None;
                        emit_fate(fates, item_id, self.layer, UiFateKind::ActionActivated);
                        return BehaviorDispatch::activated(item_id);
                    }
                }
                self.close(fates);
                BehaviorDispatch::consumed()
            }
            UiEvent::KeyDown(key) => match key {
                UiKey::ArrowDown => {
                    self.step_focus(true);
                    BehaviorDispatch::consumed()
                }
                UiKey::ArrowUp => {
                    self.step_focus(false);
                    BehaviorDispatch::consumed()
                }
                UiKey::Enter | UiKey::Space => {
                    let Some(idx) = self.focused_index else {
                        return BehaviorDispatch::consumed();
                    };
                    let item_id = self.items[idx];
                    if self.is_item_disabled(idx) {
                        emit_fate(fates, item_id, self.layer, UiFateKind::FocusRejectedDisabled);
                        return BehaviorDispatch::consumed();
                    }
                    self.expanded = false;
                    self.focused_index = None;
                    emit_fate(fates, item_id, self.layer, UiFateKind::ActionActivated);
                    BehaviorDispatch::activated(item_id)
                }
                UiKey::Escape => {
                    self.close(fates);
                    BehaviorDispatch::consumed()
                }
                _ => BehaviorDispatch::ignored(),
            },
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapTarget {
    pub node: UiNodeId,
    pub rect: UiRect,
    pub snap_radius_px: f32,
}

pub fn resolve_snap_target(
    source: UiNodeId,
    x: f32,
    y: f32,
    targets: &[SnapTarget],
) -> Option<UiNodeId> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let mut best: Option<(f32, f32, u32, UiNodeId)> = None;
    for target in targets {
        if target.node == source {
            continue;
        }
        let rect = target.rect;
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
        {
            continue;
        }
        let radius = if target.snap_radius_px.is_finite() {
            target.snap_radius_px.max(0.0)
        } else {
            0.0
        };
        let dx = if x < rect.x {
            rect.x - x
        } else if x > rect.right() {
            x - rect.right()
        } else {
            0.0
        };
        let dy = if y < rect.y {
            rect.y - y
        } else if y > rect.bottom() {
            y - rect.bottom()
        } else {
            0.0
        };
        let edge_dist_sq = dx * dx + dy * dy;
        if edge_dist_sq > radius * radius {
            continue;
        }
        let center = rect.center();
        let cdx = x - center[0];
        let cdy = y - center[1];
        let center_dist_sq = cdx * cdx + cdy * cdy;
        match best {
            None => best = Some((edge_dist_sq, center_dist_sq, target.node.0, target.node)),
            Some((best_edge, best_center, best_id, _)) => {
                if edge_dist_sq < best_edge
                    || (edge_dist_sq == best_edge && center_dist_sq < best_center)
                    || (edge_dist_sq == best_edge
                        && center_dist_sq == best_center
                        && target.node.0 < best_id)
                {
                    best = Some((edge_dist_sq, center_dist_sq, target.node.0, target.node));
                }
            }
        }
    }
    best.map(|(_, _, _, node)| node)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotTileAction {
    #[default]
    None,
    Select,
    DrillIn,
    HoverPreview,
    DragStart,
    DropCommit {
        source: UiNodeId,
        target: UiNodeId,
    },
    DropCanceled,
}

pub type SubpartNodeAction = SlotTileAction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotTileBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub double_click_ms: u32,
    pub since_last_click_ms: u32,
    pub hovered: bool,
    pub pressed: bool,
    pub selected: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub dragging: bool,
    pub active_snap_target: Option<UiNodeId>,
    pub disabled: bool,
    pub invalid: bool,
}

impl SlotTileBehavior {
    pub const fn new(id: UiNodeId, layer: i32) -> Self {
        Self {
            id,
            layer,
            double_click_ms: 350,
            since_last_click_ms: u32::MAX,
            hovered: false,
            pressed: false,
            selected: false,
            focused: false,
            focus_visible: false,
            dragging: false,
            active_snap_target: None,
            disabled: false,
            invalid: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focus_visible,
            pressed: self.pressed || self.dragging,
            selected: self.selected,
            expanded: false,
            disabled: self.disabled,
            loading: false,
            invalid: self.invalid,
            success: false,
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> (BehaviorDispatch, SlotTileAction) {
        self.handle_event_with_targets(event, bounds, &[], fates)
    }

    pub fn handle_event_with_targets(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        snap_targets: &[SnapTarget],
        fates: Option<&mut UiFateLog>,
    ) -> (BehaviorDispatch, SlotTileAction) {
        match event {
            UiEvent::Tick { dt_ms } => {
                self.since_last_click_ms = self.since_last_click_ms.saturating_add(dt_ms);
                (BehaviorDispatch::ignored(), SlotTileAction::None)
            }
            UiEvent::PointerMove { x, y } => {
                let inside = bounds.contains(x, y);
                let entered = !self.hovered && inside;
                self.hovered = !self.disabled && inside;
                if self.dragging {
                    self.active_snap_target = resolve_snap_target(self.id, x, y, snap_targets);
                    return (BehaviorDispatch::consumed(), SlotTileAction::None);
                }
                if self.pressed && !inside && !self.disabled {
                    self.dragging = true;
                    self.active_snap_target = resolve_snap_target(self.id, x, y, snap_targets);
                    return (BehaviorDispatch::consumed(), SlotTileAction::DragStart);
                }
                if entered && !self.disabled {
                    (BehaviorDispatch::ignored(), SlotTileAction::HoverPreview)
                } else {
                    (BehaviorDispatch::ignored(), SlotTileAction::None)
                }
            }
            UiEvent::PointerDown { x, y, button } => {
                if !bounds.contains(x, y) {
                    return (BehaviorDispatch::ignored(), SlotTileAction::None);
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return (BehaviorDispatch::consumed(), SlotTileAction::None);
                }
                self.focused = true;
                self.focus_visible = false;
                if button == 1 {
                    emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                    return (BehaviorDispatch::activated(self.id), SlotTileAction::DrillIn);
                }
                if button == 0 {
                    self.pressed = true;
                    return (BehaviorDispatch::consumed(), SlotTileAction::None);
                }
                (BehaviorDispatch::ignored(), SlotTileAction::None)
            }
            UiEvent::PointerUp { x, y, button } => {
                if button != 0 || (!self.pressed && !self.dragging) {
                    return (BehaviorDispatch::ignored(), SlotTileAction::None);
                }
                let was_dragging = self.dragging;
                self.pressed = false;
                self.dragging = false;
                self.active_snap_target = None;
                if was_dragging {
                    if !self.disabled {
                        if let Some(target) = resolve_snap_target(self.id, x, y, snap_targets) {
                            emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                            return (
                                BehaviorDispatch::activated(self.id),
                                SlotTileAction::DropCommit {
                                    source: self.id,
                                    target,
                                },
                            );
                        }
                    }
                    return (BehaviorDispatch::consumed(), SlotTileAction::DropCanceled);
                }
                if bounds.contains(x, y) && !self.disabled {
                    self.selected = true;
                    let action = if self.since_last_click_ms <= self.double_click_ms {
                        self.since_last_click_ms = u32::MAX;
                        SlotTileAction::DrillIn
                    } else {
                        self.since_last_click_ms = 0;
                        SlotTileAction::Select
                    };
                    emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                    return (BehaviorDispatch::activated(self.id), action);
                }
                (BehaviorDispatch::consumed(), SlotTileAction::None)
            }
            UiEvent::KeyDown(UiKey::Escape) if self.dragging => {
                self.dragging = false;
                self.pressed = false;
                self.active_snap_target = None;
                (BehaviorDispatch::consumed(), SlotTileAction::DropCanceled)
            }
            UiEvent::KeyDown(UiKey::Enter) if self.focused && !self.disabled => {
                self.focus_visible = true;
                self.selected = true;
                emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                (BehaviorDispatch::activated(self.id), SlotTileAction::DrillIn)
            }
            UiEvent::KeyDown(UiKey::Space) if self.focused && !self.disabled => {
                self.focus_visible = true;
                self.selected = true;
                emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                (BehaviorDispatch::activated(self.id), SlotTileAction::Select)
            }
            _ => (BehaviorDispatch::ignored(), SlotTileAction::None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubpartNodeBehavior {
    pub slot: SlotTileBehavior,
    pub parent: Option<UiNodeId>,
    pub inspecting: bool,
}

impl SubpartNodeBehavior {
    pub const fn new(id: UiNodeId, layer: i32) -> Self {
        Self {
            slot: SlotTileBehavior::new(id, layer),
            parent: None,
            inspecting: false,
        }
    }

    pub const fn with_parent(mut self, parent: UiNodeId) -> Self {
        self.parent = Some(parent);
        self
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.slot.set_focused(focused, visible);
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        self.slot.disabled = disabled;
        if disabled {
            self.slot.hovered = false;
            self.slot.pressed = false;
            self.slot.dragging = false;
            self.slot.active_snap_target = None;
            self.slot.focused = false;
            self.slot.focus_visible = false;
            self.inspecting = false;
        }
    }

    pub fn active_snap_target(&self) -> Option<UiNodeId> {
        self.slot.active_snap_target
    }

    pub fn state_mask(&self) -> UiStateMask {
        self.slot.state_mask()
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        snap_targets: &[SnapTarget],
        fates: Option<&mut UiFateLog>,
    ) -> (BehaviorDispatch, SubpartNodeAction) {
        let result = self
            .slot
            .handle_event_with_targets(event, bounds, snap_targets, fates);
        self.inspecting = self.slot.hovered && !self.slot.disabled && !self.slot.dragging;
        result
    }
}
