use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;
use strata_core::ActionEdge;
use strata_ui::fate::{UiFate, UiFateKind, UiFateLog};
use strata_ui::UiNodeId;

use crate::{EntityId, FateRecord, InputFate, TickInputs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEdgeSource {
    Pointer,
    Keyboard,
    ScreenReader,
    Ime,
}

impl UiEdgeSource {
    fn synthetic(self) -> bool {
        matches!(self, Self::ScreenReader | Self::Ime)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiActivation {
    Scrub,
    Zoom,
    Activate(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiActivationEdge {
    pub control_id: UiNodeId,
    pub layer: i32,
    pub tick: u64,
    pub source: UiEdgeSource,
    pub action: UiActivation,
}

/// One per input stream. Submit all activations for a tick together.
#[derive(Default)]
pub struct UiEdgeDeduplicator {
    tick: u64,
    sources: BTreeMap<UiNodeId, UiEdgeSource>,
}

impl UiEdgeDeduplicator {
    fn admit(&mut self, edge: UiActivationEdge) -> bool {
        if self.tick != edge.tick {
            self.sources.clear();
            self.tick = edge.tick;
        }
        if let Some(previous) = self.sources.get_mut(&edge.control_id) {
            if edge.source.synthetic() {
                return false;
            }
            return !core::mem::replace(previous, edge.source).synthetic();
        }
        self.sources.insert(edge.control_id, edge.source);
        true
    }
}

/// Returns the zero-based index into this tick's `TickReport::fates`.
/// Local gestures have no ordinal. Synthetic echoes add no log entry.
pub fn emit_single_ui_edge(
    edge: UiActivationEdge,
    inputs: &mut TickInputs,
    log: &mut UiFateLog,
    dedup: &mut UiEdgeDeduplicator,
) -> Option<u64> {
    let ordinal = match edge.action {
        UiActivation::Scrub | UiActivation::Zoom => None,
        UiActivation::Activate(action) => {
            if !dedup.admit(edge) {
                return None;
            }
            let index = inputs.edges.len() as u64;
            inputs.edges.push(ActionEdge {
                action,
                pressed: true,
            });
            Some(index)
        }
    };
    log.push_with_ordinal(
        edge.control_id,
        edge.layer,
        UiFateKind::ActionActivated,
        ordinal,
    );
    ordinal
}

fn resolve_ui_fate(ui: UiFate, lookup: &dyn Fn(u32) -> Option<EntityId>) -> InputFate {
    match lookup(ui.node) {
        Some(ui_entity) => InputFate::ConsumedByUi {
            ui_entity,
            layer: ui.layer,
        },
        None => InputFate::Unhandled,
    }
}

pub fn map_ui_fates(
    fates: &[(u64, u64, u16, bool, UiFate)],
    lookup: &dyn Fn(u32) -> Option<EntityId>,
) -> Vec<FateRecord> {
    let mut seen_edges: BTreeSet<(u64, u64, u16, bool)> = BTreeSet::new();
    let mut out = Vec::with_capacity(fates.len());
    for &(tick, seq, action, pressed, ui) in fates {
        if !seen_edges.insert((tick, seq, action, pressed)) {
            continue;
        }
        out.push(FateRecord {
            tick,
            seq,
            action,
            pressed,
            fate: resolve_ui_fate(ui, lookup),
        });
    }
    out
}

pub fn map_ui_fate_log(
    tick: u64,
    seq: u64,
    action: u16,
    pressed: bool,
    log: &UiFateLog,
    lookup: &dyn Fn(u32) -> Option<EntityId>,
) -> Vec<FateRecord> {
    let mut best_resolved: Option<(i32, InputFate)> = None;
    let mut best_fallback: Option<(i32, InputFate)> = None;
    for entry in log.entries() {
        if entry.kind == UiFateKind::ToastExpired {
            continue;
        }
        let fate = resolve_ui_fate(entry.fate, lookup);
        match fate {
            InputFate::ConsumedByUi { layer, .. } => {
                if best_resolved.is_none_or(|(best_layer, _)| layer > best_layer) {
                    best_resolved = Some((layer, fate));
                }
            }
            _ => {
                if best_fallback.is_none_or(|(best_layer, _)| entry.fate.layer > best_layer) {
                    best_fallback = Some((entry.fate.layer, fate));
                }
            }
        }
    }
    let Some((_, fate)) = best_resolved.or(best_fallback) else {
        return Vec::new();
    };
    vec![FateRecord {
        tick,
        seq,
        action,
        pressed,
        fate,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InputFateLedger;
    use strata_ui::UiNodeId;

    #[test]
    fn maps_consumed_by_ui_once_per_edge_and_falls_back_when_missing() {
        let entity = EntityId::new(7, 2);
        let lookup = |node: u32| (node == 42).then_some(entity);
        let input = [
            (10, 1, 3, true, UiFate::new(UiNodeId(42), 20)),
            (10, 1, 3, true, UiFate::new(UiNodeId(42), 20)),
            (10, 2, 3, false, UiFate::new(UiNodeId(99), 5)),
        ];
        let records = map_ui_fates(&input, &lookup);
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0],
            FateRecord {
                tick: 10,
                seq: 1,
                action: 3,
                pressed: true,
                fate: InputFate::ConsumedByUi {
                    ui_entity: entity,
                    layer: 20,
                },
            }
        );
        assert_eq!(
            records[1],
            FateRecord {
                tick: 10,
                seq: 2,
                action: 3,
                pressed: false,
                fate: InputFate::Unhandled,
            }
        );
        assert_eq!(
            InputFate::from_bytes(records[0].fate.to_bytes()),
            Some(records[0].fate)
        );
    }

    #[test]
    fn maps_fate_log_deduplicating_edges_and_ignoring_toasts() {
        let mut log = UiFateLog::default();
        log.push(UiNodeId(10), 20, UiFateKind::TrapBlockedLowerLayer);
        log.push(UiNodeId(10), 20, UiFateKind::ActionActivated);
        log.push(UiNodeId(11), 0, UiFateKind::ToastExpired);
        log.push(UiNodeId(12), 25, UiFateKind::ModalDismissed);

        let e10 = EntityId::new(10, 1);
        let lookup = |node: u32| (node == 10).then_some(e10);
        let records = map_ui_fate_log(55, 100, 4, true, &log, &lookup);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].tick, 55);
        assert_eq!(records[0].seq, 100);
        assert_eq!(
            records[0].fate,
            InputFate::ConsumedByUi {
                ui_entity: e10,
                layer: 20,
            }
        );

        let mut ledger = InputFateLedger::new(16);
        ledger.extend(&records);
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger.fate_of(100), Some(records[0]));
        assert!(ledger.fate_of(101).is_none());

        let e12 = EntityId::new(12, 3);
        let lookup_both = |node: u32| match node {
            10 => Some(e10),
            12 => Some(e12),
            _ => None,
        };
        let high_layer = map_ui_fate_log(55, 100, 4, true, &log, &lookup_both);
        assert_eq!(high_layer.len(), 1);
        assert_eq!(high_layer[0].seq, 100);
        assert_eq!(
            high_layer[0].fate,
            InputFate::ConsumedByUi {
                ui_entity: e12,
                layer: 25,
            }
        );

        let unresolved = map_ui_fate_log(55, 100, 4, true, &log, &|_| None);
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].seq, 100);
        assert_eq!(unresolved[0].fate, InputFate::Unhandled);

        let mut toast_only = UiFateLog::default();
        toast_only.push(UiNodeId(11), 0, UiFateKind::ToastExpired);
        assert!(map_ui_fate_log(55, 100, 4, true, &toast_only, &lookup_both).is_empty());
    }
}
