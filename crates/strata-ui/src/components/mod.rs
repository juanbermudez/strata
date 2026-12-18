use crate::{StateAttr, UiDrawCmd, UiDrawList, UiRect};

pub mod controls;
pub mod navigation;
pub mod overlays;
pub mod style;
pub mod telemetry;

pub use controls::{
    ButtonProps, HoldButtonProps, HoldIndicatorMode, SlotTileProps, SubpartNodeProps, push_button,
    push_hold_button, push_slot_tile, push_subpart_node, resolve_slot_tile_group,
    resolve_slot_tile_node, resolve_subpart_group, resolve_subpart_node,
};
pub use navigation::{
    ScrollAreaProps, VirtualListRow, push_scroll_area, push_segmented_switch, push_tabs,
    push_virtual_list, scroll_content_rect, segmented_switch_rects, tabs_rects,
};
pub use overlays::{
    DrawerEdge, DrawerProps, FloatingPickerProps, ModalLayerProps, PopoverProps, drawer_rect,
    push_drawer, push_floating_picker, push_modal_layer, push_popover,
};
pub use style::{
    ComponentPalette, ComponentStyle, ResolvedStyleColors, blend_rgba, enter_scaled_rect,
    press_scaled_rect, push_focus_ring, resolve_surface_colors, scale_rect_around_center,
    with_alpha,
};
pub use telemetry::{
    DeltaBarProps, TelemetryGaugeProps, TelemetrySlotLayout, push_delta_bar, push_telemetry_gauge,
    telemetry_slot_layout,
};

#[derive(Clone, Debug)]
pub struct ComponentFrame {
    pub rect: UiRect,
    pub attr: StateAttr,
}

pub fn push_panel(frame: &ComponentFrame, out: &mut UiDrawList) {
    let default_style = ComponentStyle::dark();
    push_panel_styled(frame, &default_style, None, out);
}

pub fn push_panel_styled(
    frame: &ComponentFrame,
    style: &ComponentStyle,
    clip: Option<UiRect>,
    out: &mut UiDrawList,
) {
    let colors = resolve_surface_colors(frame.attr, style);
    out.commands.push(UiDrawCmd::Quad {
        rect: frame.rect,
        radius_px: style.radius_md,
        fill_rgba: colors.fill,
        border_rgba: colors.border,
        border_px: colors.border_px,
        clip,
    });
    push_focus_ring(
        frame.rect,
        style.radius_md,
        frame.attr.states,
        style,
        clip,
        out,
    );
}
