use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use strata_ui::fate::{UiFate, UiFateKind, UiFateLog};

use crate::{EntityId, FateRecord, InputFate};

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
    seq_base: u64,
    action: u16,
    pressed: bool,
    log: &UiFateLog,
    lookup: &dyn Fn(u32) -> Option<EntityId>,
) -> Vec<FateRecord> {
    let mut seen: BTreeSet<(u32, i32)> = BTreeSet::new();
    let mut out = Vec::new();
    for entry in log.entries() {
        if entry.kind == UiFateKind::ToastExpired {
            continue;
        }
        if !seen.insert((entry.fate.node, entry.fate.layer)) {
            continue;
        }
        let seq = seq_base.saturating_add(out.len() as u64);
        out.push(FateRecord {
            tick,
            seq,
            action,
            pressed,
            fate: resolve_ui_fate(entry.fate, lookup),
        });
    }
    out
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
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].tick, 55);
        assert_eq!(records[0].seq, 100);
        assert_eq!(
            records[0].fate,
            InputFate::ConsumedByUi {
                ui_entity: e10,
                layer: 20,
            }
        );
        assert_eq!(records[1].seq, 101);
        assert_eq!(records[1].fate, InputFate::Unhandled);

        let mut ledger = InputFateLedger::new(16);
        ledger.extend(&records);
        assert_eq!(ledger.len(), 2);
        assert_eq!(ledger.fate_of(100), Some(records[0]));
    }
}
