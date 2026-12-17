//! Built-in game-agnostic components. Authored config and runtime state are
//! separate types; runtime types never appear in a scene document.

use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use strata_core::{DetHasher, Quat, Vec3};

use crate::{plain_component, storage::hash_str, Component, EntityId, FieldDelta, FieldValue};

/// Stable authoring key plus free-form tags.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NameTag {
    pub key: String,
    pub tags: Vec<String>,
}
plain_component!(NameTag, "name", authored = true, [key, tags]);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform3D {
    pub pos: Vec3,
    pub rot: Quat,
    pub scale: Vec3,
}
impl Default for Transform3D {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            rot: Quat::IDENTITY,
            scale: Vec3::new(1.0, 1.0, 1.0),
        }
    }
}
plain_component!(Transform3D, "transform", authored = true, [pos, rot, scale]);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParentLink {
    pub parent: EntityId,
}
plain_component!(ParentLink, "parent", authored = true, [parent]);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Velocity3D {
    pub lin: Vec3,
}
plain_component!(Velocity3D, "velocity", authored = false, [lin]);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColliderShape {
    /// Axis-aligned box centered on the transform position.
    Box {
        half_extents: Vec3,
    },
    /// Upright capsule. `half_height` is the center-to-tip distance.
    Capsule {
        radius: f32,
        half_height: f32,
    },
    Sphere {
        radius: f32,
    },
}
impl Default for ColliderShape {
    fn default() -> Self {
        Self::Box {
            half_extents: Vec3::new(0.5, 0.5, 0.5),
        }
    }
}
impl FieldValue for ColliderShape {
    fn hash_field(&self, h: &mut DetHasher) {
        match *self {
            Self::Box { half_extents } => {
                h.write_u64(1);
                half_extents.hash_field(h);
            }
            Self::Capsule {
                radius,
                half_height,
            } => {
                h.write_u64(2);
                h.write_f32(radius);
                h.write_f32(half_height);
            }
            Self::Sphere { radius } => {
                h.write_u64(3);
                h.write_f32(radius);
            }
        }
    }
    fn all_finite(&self) -> bool {
        match *self {
            Self::Box { half_extents } => half_extents.is_finite(),
            Self::Capsule {
                radius,
                half_height,
            } => radius.is_finite() && half_height.is_finite(),
            Self::Sphere { radius } => radius.is_finite(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColliderComponent {
    pub shape: ColliderShape,
    pub solid: bool,
}
impl Default for ColliderComponent {
    fn default() -> Self {
        Self {
            shape: ColliderShape::default(),
            solid: true,
        }
    }
}
plain_component!(
    ColliderComponent,
    "collider",
    authored = true,
    [shape, solid]
);

/// Authored kinematic character parameters. SI units: m, m/s, m/s².
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterComponent {
    pub move_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub radius: f32,
    /// Capsule center-to-tip distance.
    pub half_height: f32,
    pub step_height: f32,
}
impl Default for CharacterComponent {
    fn default() -> Self {
        Self {
            move_speed: 4.0,
            jump_speed: 5.0,
            gravity: 9.81,
            radius: 0.3,
            half_height: 0.9,
            step_height: 0.3,
        }
    }
}
plain_component!(
    CharacterComponent,
    "character",
    authored = true,
    [
        move_speed,
        jump_speed,
        gravity,
        radius,
        half_height,
        step_height
    ]
);

/// In-flight jump bookkeeping. Hashed and restored with the page, so a
/// rollback never leaves a stale trace.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct JumpState {
    pub launch_tick: u64,
    pub launch_pos: Vec3,
    pub launch_foot_y: f32,
    pub apex_foot_y: f32,
    pub target: Option<EntityId>,
    pub target_top_y: f32,
    pub best_horizontal_mm: i32,
}
impl FieldValue for JumpState {
    fn hash_field(&self, h: &mut DetHasher) {
        self.launch_tick.hash_field(h);
        self.launch_pos.hash_field(h);
        self.launch_foot_y.hash_field(h);
        self.apex_foot_y.hash_field(h);
        self.target.hash_field(h);
        self.target_top_y.hash_field(h);
        self.best_horizontal_mm.hash_field(h);
    }
    fn all_finite(&self) -> bool {
        self.launch_pos.is_finite()
            && self.launch_foot_y.is_finite()
            && self.apex_foot_y.is_finite()
            && self.target_top_y.is_finite()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CharacterRuntime {
    pub grounded: bool,
    /// Foot-to-support distance in millimeters (0 while grounded).
    pub ground_gap_mm: i32,
    /// Vertical margin of the most recent finished jump.
    pub last_ledge_gap_mm: i32,
    pub air_ticks: u32,
    pub jump: Option<JumpState>,
}
plain_component!(
    CharacterRuntime,
    "character_runtime",
    authored = false,
    [grounded, ground_gap_mm, last_ledge_gap_mm, air_ticks, jump]
);

/// Axis-aligned trigger volume centered on the transform position.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TriggerComponent {
    pub half_extents: Vec3,
    pub event_tag: String,
}
plain_component!(
    TriggerComponent,
    "trigger",
    authored = true,
    [half_extents, event_tag]
);

/// Screen-space UI node. `rect_px` is `[x, y, width, height]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiNodeComponent {
    pub node_id: String,
    pub rect_px: [i32; 4],
    pub z_layer: i32,
    pub visible: bool,
    pub modal: bool,
    /// Bit `i` set: the node consumes action `i` of the scene action table.
    pub captures_actions: u64,
}
plain_component!(
    UiNodeComponent,
    "ui",
    authored = true,
    [node_id, rect_px, z_layer, visible, modal, captures_actions]
);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LightKind {
    #[default]
    Point,
    Spot {
        cone_deg: f32,
    },
    Directional,
}
impl FieldValue for LightKind {
    fn hash_field(&self, h: &mut DetHasher) {
        match *self {
            Self::Point => h.write_u64(1),
            Self::Spot { cone_deg } => {
                h.write_u64(2);
                h.write_f32(cone_deg);
            }
            Self::Directional => h.write_u64(3),
        }
    }
    fn all_finite(&self) -> bool {
        match *self {
            Self::Spot { cone_deg } => cone_deg.is_finite(),
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LightComponent {
    pub kind: LightKind,
    pub color: Vec3,
    pub intensity: f32,
    pub range: f32,
    pub shadows: bool,
}
plain_component!(
    LightComponent,
    "light",
    authored = true,
    [kind, color, intensity, range, shadows]
);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshComponent {
    pub asset: String,
    pub visible: bool,
}
plain_component!(MeshComponent, "mesh", authored = true, [asset, visible]);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BehaviorComponent {
    pub behavior_name: String,
}
plain_component!(
    BehaviorComponent,
    "behavior",
    authored = true,
    [behavior_name]
);

/// Per-rule last firing tick (`-1` = never). Drives cooldown guards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BehaviorRuntime {
    pub last_fired: Vec<i64>,
}
plain_component!(
    BehaviorRuntime,
    "behavior_runtime",
    authored = false,
    [last_fired]
);

/// Named integer variables. Diffs report one field per differing key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VarsComponent {
    pub vars: BTreeMap<String, i64>,
}
impl Component for VarsComponent {
    const NAME: &'static str = "vars";
    const AUTHORED: bool = true;
    fn hash_into(&self, h: &mut DetHasher) {
        h.write_u64(self.vars.len() as u64);
        for (k, v) in &self.vars {
            hash_str(h, k);
            h.write_u64(*v as u64);
        }
    }
    fn diff_fields(&self, other: &Self, out: &mut Vec<FieldDelta>) {
        let keys: alloc::collections::BTreeSet<&String> =
            self.vars.keys().chain(other.vars.keys()).collect();
        for k in keys {
            let (l, r) = (self.vars.get(k), other.vars.get(k));
            if l != r {
                out.push(FieldDelta {
                    field: k.clone(),
                    left: format!("{l:?}"),
                    right: format!("{r:?}"),
                });
            }
        }
    }
    fn first_nonfinite(&self) -> Option<&'static str> {
        None
    }
}
