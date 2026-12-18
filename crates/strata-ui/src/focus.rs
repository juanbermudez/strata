use crate::UiNodeId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusLayer {
    pub layer_id: i32,
    pub modal: bool,
    pub return_to: Option<UiNodeId>,
}
