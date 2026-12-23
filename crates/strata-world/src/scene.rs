//! Scene documents, the seven-op atomic patch language and revision history.

use alloc::{
    boxed::Box,
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    behavior::{compile, BehaviorDef, BehaviorProgram},
    smart_object::SmartObjectComponent,
    RevisionId,
};

pub const SCENE_VERSION: u32 = 1;
pub const MAX_ACTIONS: usize = 64;

fn yes() -> bool {
    true
}
fn ones() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}
fn identity() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}
fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformDoc {
    #[serde(default)]
    pub pos: [f32; 3],
    #[serde(default = "identity")]
    pub rot: [f32; 4],
    #[serde(default = "ones")]
    pub scale: [f32; 3],
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Box,
    Capsule,
    Sphere,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColliderDoc {
    pub shape: ShapeKind,
    #[serde(default)]
    pub half_extents: [f32; 3],
    #[serde(default)]
    pub radius: f32,
    #[serde(default)]
    pub half_height: f32,
    #[serde(default = "yes")]
    pub solid: bool,
}

fn d_move() -> f32 {
    4.0
}
fn d_jump() -> f32 {
    5.0
}
fn d_gravity() -> f32 {
    9.81
}
fn d_radius() -> f32 {
    0.3
}
fn d_half() -> f32 {
    0.9
}
fn d_step() -> f32 {
    0.3
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterDoc {
    #[serde(default = "d_move")]
    pub move_speed: f32,
    #[serde(default = "d_jump")]
    pub jump_speed: f32,
    #[serde(default = "d_gravity")]
    pub gravity: f32,
    #[serde(default = "d_radius")]
    pub radius: f32,
    #[serde(default = "d_half")]
    pub half_height: f32,
    #[serde(default = "d_step")]
    pub step_height: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerDoc {
    pub half_extents: [f32; 3],
    #[serde(default)]
    pub event_tag: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiNodeDoc {
    pub node_id: String,
    pub rect_px: [i32; 4],
    #[serde(default)]
    pub z_layer: i32,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub modal: bool,
    /// Action names this node consumes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKindDoc {
    Point,
    Spot,
    Directional,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightDoc {
    pub kind: LightKindDoc,
    #[serde(default = "ones")]
    pub color: [f32; 3],
    #[serde(default)]
    pub intensity: f32,
    #[serde(default)]
    pub range: f32,
    #[serde(default)]
    pub cone_deg: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shadows: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshDoc {
    pub asset: String,
    #[serde(default = "yes")]
    pub visible: bool,
}

/// Authored components of one entity. Each key is optional.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<TransformDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider: Option<ColliderDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<CharacterDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<TriggerDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<UiNodeDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<LightDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<MeshDoc>,
    /// Behavior name in `SceneDoc::behaviors`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behavior: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vars: Option<BTreeMap<String, i64>>,
    /// Interaction station slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smart_object: Option<SmartObjectComponent>,
}

/// Component keys a patch may address, in canonical order.
pub const COMPONENT_KEYS: [&str; 11] = [
    "transform",
    "collider",
    "character",
    "trigger",
    "ui",
    "light",
    "mesh",
    "behavior",
    "vars",
    "smart_object",
    "tags",
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub components: ComponentSet,
}

impl EntityRecord {
    /// JSON form of one addressable component, `None` when absent.
    pub fn component_json(&self, key: &str) -> Option<Value> {
        let c = &self.components;
        let v = match key {
            "transform" => serde_json::to_value(c.transform.as_ref()?),
            "collider" => serde_json::to_value(c.collider.as_ref()?),
            "character" => serde_json::to_value(c.character.as_ref()?),
            "trigger" => serde_json::to_value(c.trigger.as_ref()?),
            "ui" => serde_json::to_value(c.ui.as_ref()?),
            "light" => serde_json::to_value(c.light.as_ref()?),
            "mesh" => serde_json::to_value(c.mesh.as_ref()?),
            "behavior" => serde_json::to_value(c.behavior.as_ref()?),
            "vars" => serde_json::to_value(c.vars.as_ref()?),
            "smart_object" => serde_json::to_value(c.smart_object.as_ref()?),
            "tags" => {
                if self.tags.is_empty() {
                    return None;
                }
                serde_json::to_value(&self.tags)
            }
            _ => return None,
        };
        v.ok()
    }

    /// Replaces one component from JSON. Validates the shape of the value.
    pub fn set_component_json(&mut self, key: &str, value: Value) -> Result<(), String> {
        fn de<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
            serde_json::from_value(v).map_err(|e| e.to_string())
        }
        let c = &mut self.components;
        match key {
            "transform" => c.transform = Some(de(value)?),
            "collider" => c.collider = Some(de(value)?),
            "character" => c.character = Some(de(value)?),
            "trigger" => c.trigger = Some(de(value)?),
            "ui" => c.ui = Some(de(value)?),
            "light" => c.light = Some(de(value)?),
            "mesh" => c.mesh = Some(de(value)?),
            "behavior" => c.behavior = Some(de(value)?),
            "vars" => c.vars = Some(de(value)?),
            "smart_object" => c.smart_object = Some(de(value)?),
            "tags" => self.tags = de(value)?,
            _ => return Err(format!("unknown component '{key}'")),
        }
        Ok(())
    }

    pub fn remove_component(&mut self, key: &str) -> Result<bool, String> {
        let c = &mut self.components;
        let had = match key {
            "transform" => c.transform.take().is_some(),
            "collider" => c.collider.take().is_some(),
            "character" => c.character.take().is_some(),
            "trigger" => c.trigger.take().is_some(),
            "ui" => c.ui.take().is_some(),
            "light" => c.light.take().is_some(),
            "mesh" => c.mesh.take().is_some(),
            "behavior" => c.behavior.take().is_some(),
            "vars" => c.vars.take().is_some(),
            "smart_object" => c.smart_object.take().is_some(),
            "tags" => !core::mem::take(&mut self.tags).is_empty(),
            _ => return Err(format!("unknown component '{key}'")),
        };
        Ok(had)
    }
}

/// Canonical scene document. Object keys are sorted (`BTreeMap`), so the
/// serialized bytes and their digest are canonical.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneDoc {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub entities: BTreeMap<String, EntityRecord>,
    #[serde(default)]
    pub behaviors: BTreeMap<String, BehaviorDef>,
}

impl SceneDoc {
    pub fn new(name: &str) -> Self {
        Self {
            version: SCENE_VERSION,
            name: name.into(),
            seed: 0,
            actions: Vec::new(),
            entities: BTreeMap::new(),
            behaviors: BTreeMap::new(),
        }
    }

    /// Decodes JSON with a located diagnostic on failure.
    pub fn decode(source: &str, bytes: &[u8]) -> Result<SceneDoc, strata_spec::Diagnostic> {
        strata_spec::decode_diagnostic(source, bytes)
    }

    pub fn to_canonical_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Digest of the canonical JSON bytes.
    pub fn digest(&self) -> u64 {
        strata_spec::digest(self.to_canonical_json().as_bytes())
    }

    pub fn action_id(&self, name: &str) -> Option<u16> {
        self.actions
            .iter()
            .position(|a| a == name)
            .map(|i| i as u16)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SceneErrorKind {
    VersionUnsupported,
    InvalidKey,
    DuplicateAction,
    TooManyActions,
    ParentMissing,
    ParentCycle,
    BehaviorMissing,
    BehaviorInvalid,
    UnknownAction,
    NonFinite,
    OutOfRange,
    UnknownComponent,
    InvalidComponent,
    EntityMissing,
    EntityExists,
    DuplicateUiNode,
    StaleRevision,
}

impl SceneErrorKind {
    pub const ALL: [SceneErrorKind; 17] = [
        Self::VersionUnsupported,
        Self::InvalidKey,
        Self::DuplicateAction,
        Self::TooManyActions,
        Self::ParentMissing,
        Self::ParentCycle,
        Self::BehaviorMissing,
        Self::BehaviorInvalid,
        Self::UnknownAction,
        Self::NonFinite,
        Self::OutOfRange,
        Self::UnknownComponent,
        Self::InvalidComponent,
        Self::EntityMissing,
        Self::EntityExists,
        Self::DuplicateUiNode,
        Self::StaleRevision,
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneError {
    pub kind: SceneErrorKind,
    pub entity: Option<String>,
    /// JSON pointer inside the document.
    pub pointer: String,
    pub detail: String,
}

impl SceneError {
    fn new(kind: SceneErrorKind, entity: Option<&str>, pointer: String, detail: String) -> Self {
        Self {
            kind,
            entity: entity.map(Into::into),
            pointer,
            detail,
        }
    }
}

/// Compiled behavior programs by name.
pub type ProgramTable = BTreeMap<String, Arc<BehaviorProgram>>;

fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 64
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_#./-".contains(&b))
}

fn finite(xs: &[f32]) -> bool {
    xs.iter().all(|x| x.is_finite())
}

/// Validates a whole document and compiles its behaviors.
pub fn validate_doc(doc: &SceneDoc) -> Result<ProgramTable, Vec<SceneError>> {
    use SceneErrorKind as K;
    let mut errs = Vec::new();
    if doc.version != SCENE_VERSION {
        errs.push(SceneError::new(
            K::VersionUnsupported,
            None,
            "/version".into(),
            format!(
                "version {} is not supported (expected {SCENE_VERSION})",
                doc.version
            ),
        ));
    }
    if doc.actions.len() > MAX_ACTIONS {
        errs.push(SceneError::new(
            K::TooManyActions,
            None,
            "/actions".into(),
            format!(
                "{} actions exceed the limit of {MAX_ACTIONS}",
                doc.actions.len()
            ),
        ));
    }
    let mut seen = BTreeSet::new();
    for (i, a) in doc.actions.iter().enumerate() {
        if !seen.insert(a.as_str()) {
            errs.push(SceneError::new(
                K::DuplicateAction,
                None,
                format!("/actions/{i}"),
                format!("action '{a}' repeats"),
            ));
        }
    }
    let mut ui_nodes = BTreeMap::new();
    for (key, rec) in &doc.entities {
        let ptr = format!("/entities/{key}");
        let e = Some(key.as_str());
        if !valid_key(key) {
            errs.push(SceneError::new(
                K::InvalidKey,
                e,
                ptr.clone(),
                "keys use [a-z0-9_#./-], 1..=64 bytes".into(),
            ));
        }
        if let Some(p) = &rec.parent {
            if !doc.entities.contains_key(p) {
                errs.push(SceneError::new(
                    K::ParentMissing,
                    e,
                    format!("{ptr}/parent"),
                    format!("parent '{p}' does not exist"),
                ));
            } else {
                let mut cur = Some(p.as_str());
                let mut steps = 0;
                while let Some(c) = cur {
                    if c == key || steps > doc.entities.len() {
                        errs.push(SceneError::new(
                            K::ParentCycle,
                            e,
                            format!("{ptr}/parent"),
                            "parent chain forms a cycle".into(),
                        ));
                        break;
                    }
                    steps += 1;
                    cur = doc.entities.get(c).and_then(|r| r.parent.as_deref());
                }
            }
        }
        let c = &rec.components;
        if let Some(b) = &c.behavior {
            if !doc.behaviors.contains_key(b) {
                errs.push(SceneError::new(
                    K::BehaviorMissing,
                    e,
                    format!("{ptr}/components/behavior"),
                    format!("behavior '{b}' is not defined"),
                ));
            }
        }
        if let Some(t) = &c.transform {
            if !finite(&t.pos) || !finite(&t.rot) || !finite(&t.scale) {
                errs.push(SceneError::new(
                    K::NonFinite,
                    e,
                    format!("{ptr}/components/transform"),
                    "transform holds a non-finite value".into(),
                ));
            }
        }
        if let Some(col) = &c.collider {
            let ok = match col.shape {
                ShapeKind::Box => col.half_extents.iter().all(|v| *v > 0.0),
                ShapeKind::Capsule => col.radius > 0.0 && col.half_height >= col.radius,
                ShapeKind::Sphere => col.radius > 0.0,
            };
            if !finite(&col.half_extents) || !col.radius.is_finite() || !col.half_height.is_finite()
            {
                errs.push(SceneError::new(
                    K::NonFinite,
                    e,
                    format!("{ptr}/components/collider"),
                    "collider holds a non-finite value".into(),
                ));
            } else if !ok {
                errs.push(SceneError::new(
                    K::OutOfRange,
                    e,
                    format!("{ptr}/components/collider"),
                    "collider dimensions must be positive".into(),
                ));
            }
        }
        if let Some(ch) = &c.character {
            let vals = [
                ch.move_speed,
                ch.jump_speed,
                ch.gravity,
                ch.radius,
                ch.half_height,
                ch.step_height,
            ];
            if !finite(&vals) {
                errs.push(SceneError::new(
                    K::NonFinite,
                    e,
                    format!("{ptr}/components/character"),
                    "character holds a non-finite value".into(),
                ));
            } else if ch.gravity <= 0.0
                || ch.radius <= 0.0
                || ch.half_height < ch.radius
                || ch.move_speed < 0.0
                || ch.jump_speed < 0.0
                || ch.step_height < 0.0
            {
                errs.push(SceneError::new(K::OutOfRange, e, format!("{ptr}/components/character"), "character needs gravity > 0, radius > 0, half_height >= radius, non-negative speeds".into()));
            }
        }
        if let Some(t) = &c.trigger {
            if !finite(&t.half_extents) || t.half_extents.iter().any(|v| *v <= 0.0) {
                errs.push(SceneError::new(
                    K::OutOfRange,
                    e,
                    format!("{ptr}/components/trigger"),
                    "trigger half_extents must be finite and positive".into(),
                ));
            }
        }
        if let Some(l) = &c.light {
            if !finite(&l.color)
                || !l.intensity.is_finite()
                || !l.range.is_finite()
                || !l.cone_deg.is_finite()
            {
                errs.push(SceneError::new(
                    K::NonFinite,
                    e,
                    format!("{ptr}/components/light"),
                    "light holds a non-finite value".into(),
                ));
            }
        }
        if let Some(ui) = &c.ui {
            if let Some(other) = ui_nodes.insert(ui.node_id.clone(), key.clone()) {
                errs.push(SceneError::new(
                    K::DuplicateUiNode,
                    e,
                    format!("{ptr}/components/ui/node_id"),
                    format!("node_id '{}' is also used by '{other}'", ui.node_id),
                ));
            }
            for (i, a) in ui.captures.iter().enumerate() {
                if doc.action_id(a).is_none() {
                    errs.push(SceneError::new(
                        K::UnknownAction,
                        e,
                        format!("{ptr}/components/ui/captures/{i}"),
                        format!("unknown action '{a}'"),
                    ));
                }
            }
        }
    }
    let mut programs = ProgramTable::new();
    for (name, def) in &doc.behaviors {
        match compile(name, def, &doc.actions) {
            Ok(p) => {
                programs.insert(name.clone(), Arc::new(p));
            }
            Err(be) => {
                let kind = if be.unknown_action.is_some() {
                    K::UnknownAction
                } else {
                    K::BehaviorInvalid
                };
                errs.push(SceneError::new(
                    kind,
                    None,
                    format!("/behaviors/{name}/rules/{}", be.rule),
                    be.detail,
                ));
            }
        }
    }
    if errs.is_empty() {
        Ok(programs)
    } else {
        Err(errs)
    }
}

/// Seven typed scene edit operations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScenePatchOp {
    AddEntity {
        id: String,
        #[serde(default)]
        record: Box<EntityRecord>,
    },
    RemoveEntity {
        id: String,
        #[serde(default)]
        recursive: bool,
    },
    /// `component` is one of [`COMPONENT_KEYS`]. With `merge`, only the listed
    /// fields of an existing component change.
    SetComponent {
        id: String,
        component: String,
        value: Value,
        #[serde(default)]
        merge: bool,
    },
    RemoveComponent {
        id: String,
        component: String,
    },
    Reparent {
        id: String,
        parent: Option<String>,
    },
    AttachBehavior {
        id: String,
        behavior: String,
    },
    /// `def: null` removes the definition.
    DefineBehavior {
        name: String,
        def: Option<BehaviorDef>,
    },
}

impl ScenePatchOp {
    pub fn name(&self) -> &'static str {
        match self {
            Self::AddEntity { .. } => "add_entity",
            Self::RemoveEntity { .. } => "remove_entity",
            Self::SetComponent { .. } => "set_component",
            Self::RemoveComponent { .. } => "remove_component",
            Self::Reparent { .. } => "reparent",
            Self::AttachBehavior { .. } => "attach_behavior",
            Self::DefineBehavior { .. } => "define_behavior",
        }
    }

    pub const NAMES: [&'static str; 7] = [
        "add_entity",
        "remove_entity",
        "set_component",
        "remove_component",
        "reparent",
        "attach_behavior",
        "define_behavior",
    ];
}

fn merge_json(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                match b.get_mut(&k) {
                    Some(slot) if slot.is_object() && v.is_object() => merge_json(slot, v),
                    _ => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (b, p) => *b = p,
    }
}

/// Applies ops to a copy of `doc`. Does not validate the whole result.
pub fn apply_ops(doc: &SceneDoc, ops: &[ScenePatchOp]) -> Result<SceneDoc, Vec<SceneError>> {
    use SceneErrorKind as K;
    let mut d = doc.clone();
    let mut errs = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let ptr = format!("/ops/{i}");
        let missing = |id: &str| {
            SceneError::new(
                K::EntityMissing,
                Some(id),
                ptr.clone(),
                format!("entity '{id}' does not exist"),
            )
        };
        match op {
            ScenePatchOp::AddEntity { id, record } => {
                if d.entities.contains_key(id) {
                    errs.push(SceneError::new(
                        K::EntityExists,
                        Some(id),
                        ptr.clone(),
                        format!("entity '{id}' already exists"),
                    ));
                } else {
                    d.entities.insert(id.clone(), (**record).clone());
                }
            }
            ScenePatchOp::RemoveEntity { id, recursive } => {
                if d.entities.remove(id).is_none() {
                    errs.push(missing(id));
                } else if *recursive {
                    let mut gone = BTreeSet::from([id.clone()]);
                    loop {
                        let next: Vec<String> = d
                            .entities
                            .iter()
                            .filter(|(_, r)| r.parent.as_ref().is_some_and(|p| gone.contains(p)))
                            .map(|(k, _)| k.clone())
                            .collect();
                        if next.is_empty() {
                            break;
                        }
                        for k in next {
                            d.entities.remove(&k);
                            gone.insert(k);
                        }
                    }
                }
            }
            ScenePatchOp::SetComponent {
                id,
                component,
                value,
                merge,
            } => match d.entities.get_mut(id) {
                None => errs.push(missing(id)),
                Some(rec) => {
                    let mut v = value.clone();
                    if *merge {
                        if let Some(mut base) = rec.component_json(component) {
                            merge_json(&mut base, v);
                            v = base;
                        }
                    }
                    if let Err(e) = rec.set_component_json(component, v) {
                        let kind = if COMPONENT_KEYS.contains(&component.as_str()) {
                            K::InvalidComponent
                        } else {
                            K::UnknownComponent
                        };
                        errs.push(SceneError::new(kind, Some(id), format!("{ptr}/value"), e));
                    }
                }
            },
            ScenePatchOp::RemoveComponent { id, component } => match d.entities.get_mut(id) {
                None => errs.push(missing(id)),
                Some(rec) => match rec.remove_component(component) {
                    Ok(true) => {}
                    Ok(false) => errs.push(SceneError::new(
                        K::InvalidComponent,
                        Some(id),
                        ptr.clone(),
                        format!("entity has no '{component}'"),
                    )),
                    Err(e) => errs.push(SceneError::new(
                        K::UnknownComponent,
                        Some(id),
                        ptr.clone(),
                        e,
                    )),
                },
            },
            ScenePatchOp::Reparent { id, parent } => match d.entities.get_mut(id) {
                None => errs.push(missing(id)),
                Some(rec) => rec.parent = parent.clone(),
            },
            ScenePatchOp::AttachBehavior { id, behavior } => match d.entities.get_mut(id) {
                None => errs.push(missing(id)),
                Some(rec) => rec.components.behavior = Some(behavior.clone()),
            },
            ScenePatchOp::DefineBehavior { name, def } => match def {
                Some(def) => {
                    d.behaviors.insert(name.clone(), def.clone());
                }
                None => {
                    d.behaviors.remove(name);
                }
            },
        }
    }
    if errs.is_empty() {
        Ok(d)
    } else {
        Err(errs)
    }
}

/// Net typed ops that turn `from` into `to`.
pub fn diff_docs(from: &SceneDoc, to: &SceneDoc) -> Vec<ScenePatchOp> {
    let mut ops = Vec::new();
    let names: BTreeSet<&String> = from.behaviors.keys().chain(to.behaviors.keys()).collect();
    for n in names {
        let (a, b) = (from.behaviors.get(n), to.behaviors.get(n));
        if a != b {
            ops.push(ScenePatchOp::DefineBehavior {
                name: n.clone(),
                def: b.cloned(),
            });
        }
    }
    for (k, rec) in &to.entities {
        match from.entities.get(k) {
            None => ops.push(ScenePatchOp::AddEntity {
                id: k.clone(),
                record: Box::new(rec.clone()),
            }),
            Some(old) if old != rec => {
                if old.parent != rec.parent {
                    ops.push(ScenePatchOp::Reparent {
                        id: k.clone(),
                        parent: rec.parent.clone(),
                    });
                }
                for key in COMPONENT_KEYS {
                    let (a, b) = (old.component_json(key), rec.component_json(key));
                    match (a, b) {
                        (a, Some(b)) if a.as_ref() != Some(&b) => {
                            ops.push(ScenePatchOp::SetComponent {
                                id: k.clone(),
                                component: key.into(),
                                value: b,
                                merge: false,
                            })
                        }
                        (Some(_), None) => ops.push(ScenePatchOp::RemoveComponent {
                            id: k.clone(),
                            component: key.into(),
                        }),
                        _ => {}
                    }
                }
            }
            Some(_) => {}
        }
    }
    for k in from.entities.keys() {
        if !to.entities.contains_key(k) {
            ops.push(ScenePatchOp::RemoveEntity {
                id: k.clone(),
                recursive: false,
            });
        }
    }
    ops
}

/// A validated edit between two consecutive revisions. Only
/// [`RevisionHistory`] builds it; the only way to apply it to a world is
/// `TickInputs::edits` (`INV-13`).
#[derive(Clone, Debug)]
pub struct SceneEdit {
    pub(crate) from: RevisionId,
    pub(crate) to: RevisionId,
    pub(crate) prev: Arc<SceneDoc>,
    pub(crate) doc: Arc<SceneDoc>,
    pub(crate) programs: Arc<ProgramTable>,
    pub(crate) digest: u64,
}

impl SceneEdit {
    pub fn from_revision(&self) -> RevisionId {
        self.from
    }
    pub fn to_revision(&self) -> RevisionId {
        self.to
    }
    pub fn doc(&self) -> &Arc<SceneDoc> {
        &self.doc
    }
    pub fn digest(&self) -> u64 {
        self.digest
    }

    /// Edit from an empty document to `doc`; used to instantiate worlds.
    pub(crate) fn initial(doc: Arc<SceneDoc>, programs: Arc<ProgramTable>) -> Self {
        let mut empty = SceneDoc::new(&doc.name);
        empty.version = doc.version;
        Self {
            from: RevisionId(0),
            to: RevisionId(0),
            prev: Arc::new(empty),
            digest: doc.digest(),
            doc,
            programs,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RevisionEntry {
    pub rev: RevisionId,
    pub parent: Option<RevisionId>,
    pub label: String,
    pub digest: u64,
    pub doc: Arc<SceneDoc>,
    pub programs: Arc<ProgramTable>,
    /// Ops as submitted (for a revert: the computed net ops).
    pub ops: Vec<ScenePatchOp>,
}

#[derive(Clone, Debug)]
pub struct PatchOutcome {
    pub rev: RevisionId,
    pub digest: u64,
    /// Entity keys added, removed or changed.
    pub touched: Vec<String>,
    pub edit: SceneEdit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchRejection {
    pub head: RevisionId,
    pub errors: Vec<SceneError>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryError {
    UnknownRevision(RevisionId),
}

/// Append-only revision stack over one scene document.
#[derive(Clone, Debug)]
pub struct RevisionHistory {
    entries: Vec<RevisionEntry>,
}

impl RevisionHistory {
    pub fn new(doc: SceneDoc) -> Result<Self, Vec<SceneError>> {
        let programs = validate_doc(&doc)?;
        Ok(Self {
            entries: vec![RevisionEntry {
                rev: RevisionId(0),
                parent: None,
                label: "initial".into(),
                digest: doc.digest(),
                doc: Arc::new(doc),
                programs: Arc::new(programs),
                ops: Vec::new(),
            }],
        })
    }

    pub fn head(&self) -> RevisionId {
        self.head_entry().rev
    }

    fn head_entry(&self) -> &RevisionEntry {
        self.entries
            .last()
            .expect("history always holds the initial revision")
    }

    pub fn head_doc(&self) -> &Arc<SceneDoc> {
        &self.head_entry().doc
    }

    pub fn entries(&self) -> &[RevisionEntry] {
        &self.entries
    }

    pub fn entry(&self, rev: RevisionId) -> Result<&RevisionEntry, HistoryError> {
        self.entries
            .get(usize::try_from(rev.0).unwrap_or(usize::MAX))
            .ok_or(HistoryError::UnknownRevision(rev))
    }

    pub fn digest(&self, rev: RevisionId) -> Result<u64, HistoryError> {
        self.entry(rev).map(|e| e.digest)
    }

    /// Validates and applies a patch atomically (`INV-14`). A rejection leaves
    /// the head untouched.
    pub fn apply(
        &mut self,
        base: RevisionId,
        label: &str,
        ops: &[ScenePatchOp],
    ) -> Result<PatchOutcome, PatchRejection> {
        let head = self.head();
        if base != head {
            return Err(PatchRejection {
                head,
                errors: vec![SceneError::new(
                    SceneErrorKind::StaleRevision,
                    None,
                    String::new(),
                    format!("patch base {base} is not the head {head}"),
                )],
            });
        }
        let reject = |errors| PatchRejection { head, errors };
        let next = apply_ops(&self.head_entry().doc, ops).map_err(reject)?;
        let programs = validate_doc(&next).map_err(reject)?;
        Ok(self.push(label, next, programs, ops.to_vec()))
    }

    fn push(
        &mut self,
        label: &str,
        doc: SceneDoc,
        programs: ProgramTable,
        ops: Vec<ScenePatchOp>,
    ) -> PatchOutcome {
        let prev = self.head_entry();
        let parent = prev.rev;
        let prev_doc = prev.doc.clone();
        let rev = RevisionId(parent.0 + 1);
        let digest = doc.digest();
        let doc = Arc::new(doc);
        let programs = Arc::new(programs);
        let touched = touched_keys(&prev_doc, &doc);
        self.entries.push(RevisionEntry {
            rev,
            parent: Some(parent),
            label: label.into(),
            digest,
            doc: doc.clone(),
            programs: programs.clone(),
            ops,
        });
        PatchOutcome {
            rev,
            digest,
            touched,
            edit: SceneEdit {
                from: parent,
                to: rev,
                prev: prev_doc,
                doc,
                programs,
                digest,
            },
        }
    }

    /// Appends a revision whose document equals revision `target`.
    pub fn revert_to(&mut self, target: RevisionId) -> Result<PatchOutcome, PatchRejection> {
        let head = self.head();
        let entry = self.entry(target).map_err(|_| PatchRejection {
            head,
            errors: vec![SceneError::new(
                SceneErrorKind::StaleRevision,
                None,
                String::new(),
                format!("unknown revision {target}"),
            )],
        })?;
        let doc = (*entry.doc).clone();
        let programs = (*entry.programs).clone();
        let ops = diff_docs(self.head_doc(), &doc);
        Ok(self.push(&format!("revert to {target}"), doc, programs, ops))
    }

    /// Undoes one revision while preserving subsequent independent changes.
    pub fn invert_revision(&mut self, target: RevisionId) -> Result<PatchOutcome, PatchRejection> {
        let head = self.head();
        let reject = |detail| PatchRejection {
            head,
            errors: vec![SceneError::new(
                SceneErrorKind::StaleRevision,
                None,
                String::new(),
                detail,
            )],
        };
        let entry = self
            .entry(target)
            .map_err(|_| reject(format!("unknown revision {target}")))?;
        let parent = entry
            .parent
            .ok_or_else(|| reject(format!("revision {target} has no parent")))?;
        let before = &self.entry(parent).expect("revision parent exists").doc;
        let after = &entry.doc;
        let inverse = diff_docs(after, before);
        let parts: BTreeSet<_> = inverse.iter().map(revision_part).collect();
        let mut prev = after;
        for later in &self.entries[target.0 as usize + 1..] {
            let next = &later.doc;
            for op in diff_docs(prev, next) {
                let (key, part) = revision_part(&op);
                let overlaps = parts.contains(&(key, part))
                    || (key.is_some()
                        && (parts.contains(&(key, None))
                            || (part.is_none() && parts.iter().any(|(k, _)| *k == key))));
                if overlaps {
                    return Err(reject(format!(
                        "revision {} overlaps revision {target} at {key:?} {part:?}",
                        later.rev
                    )));
                }
            }
            for (field, changed, later_changed) in [
                (
                    "version",
                    before.version != after.version,
                    prev.version != next.version,
                ),
                ("name", before.name != after.name, prev.name != next.name),
                ("seed", before.seed != after.seed, prev.seed != next.seed),
                (
                    "actions",
                    before.actions != after.actions,
                    prev.actions != next.actions,
                ),
            ] {
                if changed && later_changed {
                    return Err(reject(format!(
                        "revision {} overlaps revision {target} at {field}",
                        later.rev
                    )));
                }
            }
            prev = next;
        }
        let mut doc = apply_ops(self.head_doc(), &inverse)
            .map_err(|errors| PatchRejection { head, errors })?;
        if before.version != after.version {
            doc.version = before.version;
        }
        if before.name != after.name {
            doc.name = before.name.clone();
        }
        if before.seed != after.seed {
            doc.seed = before.seed;
        }
        if before.actions != after.actions {
            doc.actions = before.actions.clone();
        }
        let programs = validate_doc(&doc).map_err(|errors| PatchRejection { head, errors })?;
        Ok(self.push(&format!("invert {target}"), doc, programs, inverse))
    }

    /// Net typed ops between two revisions.
    pub fn diff_revisions(
        &self,
        from: RevisionId,
        to: RevisionId,
    ) -> Result<Vec<ScenePatchOp>, HistoryError> {
        Ok(diff_docs(&self.entry(from)?.doc, &self.entry(to)?.doc))
    }
}

/// Entity keys whose records differ between two documents.
pub fn touched_keys(a: &SceneDoc, b: &SceneDoc) -> Vec<String> {
    let keys: BTreeSet<&String> = a.entities.keys().chain(b.entities.keys()).collect();
    keys.into_iter()
        .filter(|k| a.entities.get(*k) != b.entities.get(*k))
        .cloned()
        .collect()
}

fn revision_part(op: &ScenePatchOp) -> (Option<&str>, Option<&str>) {
    match op {
        ScenePatchOp::AddEntity { id, .. } | ScenePatchOp::RemoveEntity { id, .. } => {
            (Some(id), None)
        }
        ScenePatchOp::SetComponent { id, component, .. }
        | ScenePatchOp::RemoveComponent { id, component } => (Some(id), Some(component)),
        ScenePatchOp::Reparent { id, .. } => (Some(id), Some("parent")),
        ScenePatchOp::AttachBehavior { id, .. } => (Some(id), Some("behavior")),
        ScenePatchOp::DefineBehavior { name, .. } => (None, Some(name)),
    }
}
