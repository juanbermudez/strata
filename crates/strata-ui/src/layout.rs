use crate::UiRect;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Padding {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

pub fn inset(rect: UiRect, p: Padding) -> UiRect {
    UiRect::new(
        rect.x + p.left,
        rect.y + p.top,
        (rect.w - p.left - p.right).max(0.0),
        (rect.h - p.top - p.bottom).max(0.0),
    )
}
