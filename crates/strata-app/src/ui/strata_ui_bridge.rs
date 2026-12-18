use crate::HostInputEvent;
use strata_ui::behavior::UiEvent;

#[derive(Clone, Debug, Default)]
pub struct BridgeAction {
    pub consumed_by_ui: bool,
    pub events: Vec<UiEvent>,
}

#[derive(Clone, Debug, Default)]
pub struct UiHostBridge {
    pub dpi_scale: f32,
}

impl UiHostBridge {
    pub fn new(dpi_scale: f32) -> Self {
        Self {
            dpi_scale: dpi_scale.max(0.5),
        }
    }

    pub fn translate(&self, _event: &HostInputEvent) -> BridgeAction {
        BridgeAction::default()
    }
}
