use alloc::vec::Vec;
use strata_ui::fate::UiFate;

use crate::{EntityId, FateRecord, InputFate};

pub fn map_ui_fates(
    fates: &[(u64, u64, u16, bool, UiFate)],
    lookup: &dyn Fn(u32) -> Option<EntityId>,
) -> Vec<FateRecord> {
    fates
        .iter()
        .map(|&(tick, seq, action, pressed, ui)| FateRecord {
            tick,
            seq,
            action,
            pressed,
            fate: match lookup(ui.node) {
                Some(ui_entity) => InputFate::ConsumedByUi {
                    ui_entity,
                    layer: ui.layer,
                },
                None => InputFate::Unhandled,
            },
        })
        .collect()
}
