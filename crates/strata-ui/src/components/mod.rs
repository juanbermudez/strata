use crate::{StateAttr, UiDrawList, UiRect};

#[derive(Clone, Debug)]
pub struct ComponentFrame {
    pub rect: UiRect,
    pub attr: StateAttr,
}

pub fn push_panel(_frame: &ComponentFrame, _out: &mut UiDrawList) {}
