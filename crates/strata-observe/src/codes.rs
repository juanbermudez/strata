//! Diagnostic code registry and `explain_code`.
//!
//! One `diagnostic_codes!` declaration produces the `DiagCode` constants, the
//! static catalog, and the lookup used by `explain_code`. Numbers never change
//! after release. Every `strata-world` error and fault variant maps to exactly
//! one code through an exhaustive `match` (`INV-22`).

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;
use strata_world::{
    replay::ReplayError, scene::SceneErrorKind, world::COMPONENT_NAMES, GuardCode, RunFault,
    ScenePatchOp, StepFault,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Family {
    Rule = 0,
    Proj = 1,
    Run = 2,
    Asset = 3,
}

impl Family {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Rule => "RULE",
            Self::Proj => "PROJ",
            Self::Run => "RUN",
            Self::Asset => "ASSET",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info = 0,
    Warn = 1,
    Error = 2,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Bits 14..16 hold the family, bits 0..14 the number. Text form `RULE_0062`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DiagCode(u16);

impl DiagCode {
    pub const fn new(family: Family, number: u16) -> Self {
        Self(((family as u16) << 14) | (number & 0x3FFF))
    }
    pub fn family(self) -> Family {
        match self.0 >> 14 {
            0 => Family::Rule,
            1 => Family::Proj,
            2 => Family::Run,
            _ => Family::Asset,
        }
    }
    pub fn number(self) -> u16 {
        self.0 & 0x3FFF
    }
    pub fn id(self) -> String {
        format!("{}_{:04}", self.family().prefix(), self.number())
    }
    pub fn doc(self) -> Option<&'static CodeDoc> {
        CATALOG.iter().find(|d| d.code == self)
    }
    pub fn severity(self) -> Severity {
        self.doc().map_or(Severity::Error, |d| d.severity)
    }
}

impl fmt::Display for DiagCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}_{:04}", self.family().prefix(), self.number())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CodeDoc {
    pub code: DiagCode,
    pub id: &'static str,
    pub name: &'static str,
    pub severity: Severity,
    pub summary: &'static str,
    pub cause: &'static str,
    pub fix: &'static str,
}

macro_rules! diagnostic_codes {
    ($( $konst:ident = $fam:ident $num:literal $id:literal $name:literal $sev:ident
        { $summary:literal, $cause:literal, $fix:literal } )*) => {
        impl DiagCode { $( pub const $konst: DiagCode = DiagCode::new(Family::$fam, $num); )* }
        /// Every released code, in declaration order.
        pub static CATALOG: &[CodeDoc] = &[ $( CodeDoc {
            code: DiagCode::$konst, id: $id, name: $name, severity: Severity::$sev,
            summary: $summary, cause: $cause, fix: $fix,
        }, )* ];
    };
}

diagnostic_codes! {
    SCENE_VERSION_UNSUPPORTED = Rule 1 "RULE_0001" "scene_version_unsupported" Error {
        "The scene document version is not supported.", "`version` differs from the engine's scene version.", "Set `version` to 1." }
    UNKNOWN_COMPONENT = Rule 2 "RULE_0002" "unknown_component" Error {
        "A patch names a component the engine does not know.", "The component key is not one of the built-in keys.", "Use a key listed by `explain_code(\"component:<name>\")`." }
    INVALID_COMPONENT = Rule 3 "RULE_0003" "invalid_component" Error {
        "A component value does not match its schema.", "A field is missing, mistyped, or unknown.", "Compare the value with the component schema." }
    FIELD_OUT_OF_RANGE = Rule 4 "RULE_0004" "field_out_of_range" Error {
        "A field value is outside its allowed range.", "Dimensions must be positive; character gravity, radius and speeds must be valid.", "Use positive extents and half_height >= radius." }
    FIELD_NONFINITE = Rule 5 "RULE_0005" "field_nonfinite" Error {
        "A float field is NaN or infinite.", "An authored value overflowed or was not a number.", "Use finite numbers." }
    INVALID_ENTITY_KEY = Rule 6 "RULE_0006" "invalid_entity_key" Error {
        "An entity key uses forbidden characters.", "Keys use [a-z0-9_#./-] and 1..=64 bytes.", "Rename the entity." }
    DUPLICATE_ENTITY_ID = Rule 10 "RULE_0010" "duplicate_entity_id" Error {
        "A patch adds an entity whose key already exists.", "`add_entity` reused a key.", "Choose a new key or use `set_component`." }
    PARENT_MISSING = Rule 11 "RULE_0011" "parent_missing" Error {
        "An entity's parent does not exist.", "The parent key is misspelled or was removed.", "Fix the key or `reparent` to null." }
    PARENT_CYCLE = Rule 12 "RULE_0012" "parent_cycle" Error {
        "Parent links form a cycle.", "An entity is its own ancestor.", "Break the cycle with `reparent`." }
    PATCH_ENTITY_MISSING = Rule 13 "RULE_0013" "patch_entity_missing" Error {
        "A patch addresses an entity that does not exist.", "The key is misspelled or was removed earlier in the patch.", "Address an existing key." }
    BEHAVIOR_REF_MISSING = Rule 30 "RULE_0030" "behavior_ref_missing" Error {
        "An entity references a behavior that is not defined.", "`behavior` names a missing `behaviors` entry.", "Add it with `define_behavior` or fix the name." }
    BEHAVIOR_INVALID = Rule 32 "RULE_0032" "behavior_invalid" Error {
        "A behavior failed to compile.", "A rule breaks a VM limit or has an invalid parameter.", "Read the detail and fix the rule." }
    BEHAVIOR_UNUSED = Rule 33 "RULE_0033" "behavior_unused" Info {
        "A behavior is defined but no entity uses it.", "No entity attaches the behavior.", "Attach it or remove it." }
    ACTION_UNKNOWN = Rule 40 "RULE_0040" "action_unknown" Error {
        "A rule or UI node names an action missing from the action table.", "The action is not listed in `actions`.", "Add the action to `actions` or fix the name." }
    ACTION_UNHANDLED = Rule 41 "RULE_0041" "action_unhandled" Warn {
        "A declared action has no handler.", "No rule, UI node, or built-in handler binds the action.", "Bind it with an `on_action` rule or remove it." }
    ACTION_SHADOWED_BY_MODAL = Rule 42 "RULE_0042" "action_shadowed_by_modal" Warn {
        "A visible modal captures gameplay actions at start.", "A modal UI node is visible in the initial document.", "Start with the modal hidden or provide a close path." }
    DUPLICATE_ACTION = Rule 43 "RULE_0043" "duplicate_action" Error {
        "An action name repeats in the action table.", "`actions` lists one name twice.", "Remove the duplicate." }
    CHARACTER_MISSING_TRANSFORM = Rule 50 "RULE_0050" "character_missing_transform" Error {
        "A character has no transform.", "The character cannot be placed.", "Add a `transform` component." }
    SPAWN_WITHOUT_SUPPORT = Rule 52 "RULE_0052" "spawn_without_support" Warn {
        "A character spawns above no solid support.", "No solid box lies below the spawn footprint.", "Add a floor or move the spawn." }
    STATIC_COLLIDERS_OVERLAP = Rule 53 "RULE_0053" "static_colliders_overlap" Warn {
        "Two solid static colliders interpenetrate.", "Box volumes overlap by more than 1 mm on every axis.", "Move or resize one of them." }
    TRIGGER_MISSING_TRANSFORM = Rule 60 "RULE_0060" "trigger_missing_transform" Error {
        "A trigger volume has no transform.", "The trigger cannot be placed.", "Add a `transform` component." }
    GAP_EXCEEDS_JUMP_ENVELOPE = Rule 62 "RULE_0062" "gap_exceeds_jump_envelope" Warn {
        "An elevated platform is higher than the character's jump apex.", "Apex v^2/(2g) is below the platform top over the support.", "Raise jump_speed or lower the platform; the fix hint carries a patch." }
    LIGHT_BUDGET_EXCEEDED = Rule 71 "RULE_0071" "light_budget_exceeded" Warn {
        "The scene exceeds the light budget.", "More than 8 local lights or more than 4 shadowed lights.", "Remove lights or disable shadows." }
    SMART_OBJECT_INVALID = Rule 80 "RULE_0080" "smart_object_invalid" Error {
        "A smart-object slot cannot be claimed as authored.", "A slot has an empty slot_id or activity_tag, a non-positive claim_radius_mm, a duplicate slot_id, or an empty tag prefix.", "Give every slot a unique slot_id, a dot-separated activity_tag and claim_radius_mm > 0." }
    SMART_OBJECT_MISSING_TRANSFORM = Rule 81 "RULE_0081" "smart_object_missing_transform" Error {
        "A smart object has no transform, so its slots have no entry point.", "The entity carries `smart_object` without `transform`.", "Add a transform to the station entity." }
    UI_OFFSCREEN = Rule 100 "RULE_0100" "ui_offscreen" Warn {
        "A UI rectangle lies partly or fully outside the viewport.", "rect_px exceeds the viewport for the checked size.", "Move or shrink the node." }
    UI_MODAL_WITHOUT_EXIT = Rule 103 "RULE_0103" "ui_modal_without_exit" Error {
        "A modal UI node has no close path.", "No rule sets the modal invisible, so it captures input forever.", "Add a rule that sets it invisible, for example on a cancel action." }
    UI_ZERO_AREA = Rule 105 "RULE_0105" "ui_zero_area" Warn {
        "A UI rectangle has zero or negative area.", "rect_px width or height is <= 0.", "Give the node a positive size." }
    UI_NODE_DUPLICATE = Rule 106 "RULE_0106" "ui_node_duplicate" Error {
        "Two UI nodes share a node_id.", "node_id must be unique.", "Rename one node." }
    UI_TARGET_MISSING = Rule 107 "RULE_0107" "ui_target_missing" Error {
        "A behavior targets a UI node that does not exist.", "`set_ui_visible.node` names no node_id.", "Fix the node name." }
    MANIFEST_MISSING = Proj 1 "PROJ_0001" "manifest_missing" Error {
        "The project manifest is missing.", "No manifest file was found.", "Create the manifest." }
    SCHEMA_VERSION_UNSUPPORTED = Proj 2 "PROJ_0002" "schema_version_unsupported" Error {
        "A project file uses an unsupported schema version.", "The file declares an unknown version.", "Migrate the file." }
    SCENE_DECODE_FAILED = Proj 3 "PROJ_0003" "scene_decode_failed" Error {
        "A scene file is not valid scene JSON.", "Syntax error or unknown field.", "Fix the reported line and column." }
    PATH_ESCAPES_PROJECT = Proj 4 "PROJ_0004" "path_escapes_project" Error {
        "A path points outside the project.", "The path uses `..` or is absolute.", "Use a project-relative path." }
    ACTION_TABLE_TOO_LARGE = Proj 5 "PROJ_0005" "action_table_too_large" Error {
        "The action table has more than 64 entries.", "Action masks are 64-bit.", "Merge or remove actions." }
    NONFINITE_STATE = Run 1 "RUN_0001" "nonfinite_state" Error {
        "A tick produced a non-finite value and was rolled back.", "Motion or a behavior overflowed a float.", "Inspect the named entity, component, and field." }
    ENTITY_CAPACITY_EXCEEDED = Run 2 "RUN_0002" "entity_capacity_exceeded" Error {
        "The entity allocator is full.", "More than 2^24 live entities.", "Despawn entities." }
    UI_NODE_MISSING = Run 3 "RUN_0003" "ui_node_missing" Warn {
        "A behavior addressed a UI node that does not exist at run time.", "The node was removed or never existed.", "Fix the behavior or the scene." }
    CHARACTER_MISSING = Run 4 "RUN_0004" "character_missing" Warn {
        "A character action ran on an entity without a character.", "`character_jump` or `character_move_axes` on a non-character.", "Attach the behavior to a character." }
    GUARD_REJECTED = Run 5 "RUN_0005" "guard_rejected" Info {
        "A declarative guard rejected an input.", "The guard margin was below zero.", "Read the guard code and signed margin." }
    BEHAVIOR_MISSING_AT_RUNTIME = Run 6 "RUN_0006" "behavior_missing_at_runtime" Error {
        "An entity is bound to a behavior that is not loaded.", "The definition was removed without detaching it.", "Attach a defined behavior." }
    PATCH_STALE_REVISION = Run 20 "RUN_0020" "patch_stale_revision" Error {
        "A patch or edit targets an old revision.", "Its base revision is not the head or the world revision.", "Rebase on the current head." }
    REPLAY_DESYNC = Run 31 "RUN_0031" "replay_desync" Error {
        "A replay produced a different state hash than the tape.", "Non-determinism or a modified tape input.", "Read the located field divergence." }
    REPLAY_STEP_FAULT = Run 32 "RUN_0032" "replay_step_fault" Error {
        "A replayed tick faulted.", "The step returned a fault during replay.", "Inspect the fault at the named tick." }
    REPLAY_TICK_OUT_OF_RANGE = Run 33 "RUN_0033" "replay_tick_out_of_range" Info {
        "A seek asked for a tick past the tape end.", "The tick exceeds the recorded range.", "Seek within the tape." }
    REPLAY_INVALID_SCENE = Run 34 "RUN_0034" "replay_invalid_scene" Error {
        "The tape's initial scene does not validate.", "The scene changed incompatibly.", "Re-record the tape." }
    FELL_OUT_OF_BOUNDS = Run 51 "RUN_0051" "fell_out_of_bounds" Error {
        "An entity fell below the scene bounds.", "No support under its path.", "Add a floor or a respawn rule." }
    ASSET_MAGIC = Asset 1 "ASSET_0001" "asset_magic" Error {
        "The asset header has an invalid signature.", "The header magic differs from the expected format.", "Use a product written in the supported format." }
    ASSET_VERSION = Asset 2 "ASSET_0002" "asset_version" Error {
        "The asset format version is unsupported.", "The header declares a version this reader cannot decode.", "Recook with a writer that targets the reader's version." }
    ASSET_FILE_LEN = Asset 3 "ASSET_0003" "asset_file_len" Error {
        "The declared asset size differs from the input size.", "The product was truncated or the header length is incorrect.", "Regenerate the product from its source." }
    ASSET_DIR_BOUNDS = Asset 4 "ASSET_0004" "asset_dir_bounds" Error {
        "The section directory or a stored section is out of bounds.", "A declared range extends past the product or overflows its offset type.", "Rebuild the directory with ranges contained in the product." }
    ASSET_ALIGN = Asset 5 "ASSET_0005" "asset_align" Error {
        "A section offset violates the asset alignment requirement.", "The writer omitted required padding or used the wrong alignment.", "Pad section starts to the alignment required by the format." }
    ASSET_OVERLAP = Asset 6 "ASSET_0006" "asset_overlap" Error {
        "Asset ranges overlap.", "The header, directory, or section payloads share bytes.", "Rebuild the product with disjoint ranges." }
    ASSET_SEMANTIC = Asset 7 "ASSET_0007" "asset_semantic" Error {
        "A section has an unrecognized semantic.", "The directory uses a section identifier outside the format's semantic table.", "Write sections with supported semantic identifiers." }
    ASSET_STRIDE_COUNT = Asset 8 "ASSET_0008" "asset_stride_count" Error {
        "A section's stride and element count disagree with its layout.", "The stride is invalid for the semantic or stride times count disagrees with the decoded length.", "Recompute the stride, count, and decoded length from the section data." }
    ASSET_CODEC = Asset 9 "ASSET_0009" "asset_codec" Error {
        "A section codec could not decode the payload.", "The codec is unsupported for the section or its stored data is invalid.", "Recook with a supported codec and verify the stored payload." }
    ASSET_DECODE_CAP = Asset 10 "ASSET_0010" "asset_decode_cap" Error {
        "The asset exceeds a decode budget.", "A section or the full product would exceed the configured decode limits.", "Reduce the cooked data to fit the target limits." }
    ASSET_SECTION_SET = Asset 11 "ASSET_0011" "asset_section_set" Error {
        "The product has an invalid set of sections.", "A required section is absent, repeated, or incompatible with the other sections.", "Emit the section set required by the product kind." }
    ASSET_CSR = Asset 12 "ASSET_0012" "asset_csr" Error {
        "A sparse section has invalid compressed sparse row data.", "Row offsets or entry indices violate the sparse layout contract.", "Rebuild the sparse rows with valid offsets and indices." }
    ASSET_FLAGS = Asset 13 "ASSET_0013" "asset_flags" Error {
        "The asset contains invalid flags.", "A reserved bit is set or the flag combination disagrees with the product layout.", "Write only the flags defined for this layout." }
    ASSET_SPARSE_ORDER = Asset 14 "ASSET_0014" "asset_sparse_order" Error {
        "Sparse accessor indices are out of order.", "The imported indices repeat or are not strictly increasing.", "Export sorted unique indices together with their corresponding values." }
    ASSET_GLTF_BOUNDS = Asset 15 "ASSET_0015" "asset_gltf_bounds" Error {
        "A glTF range extends beyond its backing data.", "A buffer view or accessor has inconsistent offsets, lengths, strides, or counts.", "Correct the buffer layout and re-export the glTF source." }
    ASSET_EXT_REQUIRED = Asset 16 "ASSET_0016" "asset_ext_required" Error {
        "The importer does not support a required glTF extension.", "The source lists an unsupported entry in extensionsRequired.", "Export using extensions supported by the importer." }
    ASSET_DIGEST = Asset 17 "ASSET_0017" "asset_digest" Error {
        "An asset digest failed verification.", "The bytes differ from the digest recorded for the product or its inputs.", "Restore the expected bytes or recook and verify a new candidate." }
    ASSET_LOCK_RACE = Asset 18 "ASSET_0018" "asset_lock_race" Error {
        "Asset lock publication lost a generation check.", "The lock advanced while this candidate was being cooked.", "Read the current generation before retrying publication." }
    ASSET_LICENSE_CLASS = Asset 19 "ASSET_0019" "asset_license_class" Error {
        "An upstream license class is ineligible for the cook profile.", "Provenance lists a disallowed class or the required rights policy is absent.", "Use an eligible input or supply the rights evidence required by the profile." }
    ASSET_BC5_CHANNEL = Asset 20 "ASSET_0020" "asset_bc5_channel" Error {
        "A BC5 texture has an invalid channel assignment.", "The source or transcoded channels differ from the target texture contract.", "Pack the expected channels and regenerate the BC5 product." }
    ASSET_COLD_BUDGET = Asset 21 "ASSET_0021" "asset_cold_budget" Error {
        "Cooked assets exceed the cold-load byte budget.", "The assets needed on the route exceed its configured ceiling.", "Reduce the initial asset payload and recook." }
    RIG_JOINT_LIMIT = Asset 22 "ASSET_0022" "rig_joint_limit" Error {
        "The rig exceeds a joint limit.", "The rig or a joint reference exceeds the supported palette range.", "Fit the joint palette and its references within the format limits." }
    RIG_WEIGHT_SUM = Asset 23 "ASSET_0023" "rig_weight_sum" Error {
        "Quantized skin weights have the wrong sum.", "A vertex's stored influences do not sum to the required quantized total.", "Normalize and requantize the vertex influences." }
    RIG_WEIGHT_ORDER = Asset 24 "ASSET_0024" "rig_weight_order" Error {
        "Skin influences violate the required ordering.", "Weights or their joint-index tie breaks are out of order.", "Sort each vertex's influences using the format's canonical order." }
    RIG_CONTRACT_MISMATCH = Asset 25 "ASSET_0025" "rig_contract_mismatch" Error {
        "The rig differs from its declared contract.", "A required joint, topology, or layout invariant changed.", "Re-export against the approved rig contract." }
    RIG_DQS_RESERVED = Asset 26 "ASSET_0026" "rig_dqs_reserved" Error {
        "The rig requests a reserved dual-quaternion skinning mode.", "The product enables a mode this format version reserves.", "Cook the rig using the supported skinning mode." }
    RIG_TWIST_AXIS = Asset 27 "ASSET_0027" "rig_twist_axis" Error {
        "A twist link has an invalid axis.", "The stored axis does not satisfy the rig's axis requirements.", "Export a valid normalized twist axis in the specified joint space." }
    RIG_SINGULAR_BLEND = Asset 28 "ASSET_0028" "rig_singular_blend" Warn {
        "Skinning produced a singular blend at the reported vertices.", "The blended transform is singular or nearly singular for the sampled pose.", "Inspect the vertex list and adjust the influences or pose." }
    RIG_REST_FALLBACK = Asset 29 "ASSET_0029" "rig_rest_fallback" Error {
        "Quality gate hold because deformation fell back to the rest pose.", "The deformer could not produce a valid result for the sampled vertex.", "Use the pose and vertex report to repair the rig before promotion." }
    UI_TEXT_METRICS_MISMATCH = Asset 30 "ASSET_0030" "ui_text_metrics_mismatch" Warn {
        "Cooked font metrics disagree with the runtime shaper.", "The font bytes, advances, kerning, or substitutions used by the two paths differ.", "Recook metrics from the exact font and compare line wrapping again." }
    UI_TEXT_FEATURE_NOT_WHITELISTED = Asset 31 "ASSET_0031" "ui_text_feature_not_whitelisted" Warn {
        "The text run uses a feature outside the wrap parity whitelist.", "Headless measurement supports only kern, tnum, lnum, zero, and case.", "Use whitelisted features for text that requires deterministic LTR wrapping." }
    UI_TEXT_GLYPH_BUDGET = Asset 32 "ASSET_0032" "ui_text_glyph_budget" Warn {
        "The glyph cache exceeded its per-frame work budget.", "Too many new glyphs or too much rasterization time was required.", "Prewarm frequently used glyphs or spread new glyphs across frames." }
    DCC_NOT_ALLOWED = Asset 33 "ASSET_0033" "dcc_not_allowed" Error {
        "DCC recipe execution is disabled.", "The host did not opt in to running approved recipes.", "Enable DCC execution in trusted host configuration for the approved workflow." }
    DCC_SANDBOX_UNAVAILABLE = Asset 34 "ASSET_0034" "dcc_sandbox_unavailable" Error {
        "The required offline DCC sandbox is unavailable.", "The host cannot enforce the recipe's process and filesystem constraints.", "Use a host with the required sandbox support." }
    DCC_DIGEST_MISMATCH = Asset 35 "ASSET_0035" "dcc_digest_mismatch" Error {
        "A DCC executable or script failed digest verification.", "The installed bytes differ from the approved recipe's SHA-256 pin.", "Install the approved bytes and verify the pin before running the recipe." }
    ASSET_BLOCK_WRAP_PAD = Asset 36 "ASSET_0036" "asset_block_wrap_pad" Error {
        "A repeating block-compressed texture has a partial edge block.", "Repeat addressing can expose padding when either dimension is not divisible by 4.", "Resize both dimensions to multiples of 4 or use ClampToEdge on both axes." }
}

/// Exhaustive mapping (`INV-22`).
pub fn code_for_scene_error(kind: SceneErrorKind) -> DiagCode {
    use SceneErrorKind as K;
    match kind {
        K::VersionUnsupported => DiagCode::SCENE_VERSION_UNSUPPORTED,
        K::InvalidKey => DiagCode::INVALID_ENTITY_KEY,
        K::DuplicateAction => DiagCode::DUPLICATE_ACTION,
        K::TooManyActions => DiagCode::ACTION_TABLE_TOO_LARGE,
        K::ParentMissing => DiagCode::PARENT_MISSING,
        K::ParentCycle => DiagCode::PARENT_CYCLE,
        K::BehaviorMissing => DiagCode::BEHAVIOR_REF_MISSING,
        K::BehaviorInvalid => DiagCode::BEHAVIOR_INVALID,
        K::UnknownAction => DiagCode::ACTION_UNKNOWN,
        K::NonFinite => DiagCode::FIELD_NONFINITE,
        K::OutOfRange => DiagCode::FIELD_OUT_OF_RANGE,
        K::UnknownComponent => DiagCode::UNKNOWN_COMPONENT,
        K::InvalidComponent => DiagCode::INVALID_COMPONENT,
        K::EntityMissing => DiagCode::PATCH_ENTITY_MISSING,
        K::EntityExists => DiagCode::DUPLICATE_ENTITY_ID,
        K::DuplicateUiNode => DiagCode::UI_NODE_DUPLICATE,
        K::StaleRevision => DiagCode::PATCH_STALE_REVISION,
    }
}

pub fn code_for_run_fault(fault: &RunFault) -> DiagCode {
    match fault {
        RunFault::FellOutOfBounds { .. } => DiagCode::FELL_OUT_OF_BOUNDS,
        RunFault::UiNodeMissing { .. } => DiagCode::UI_NODE_MISSING,
        RunFault::BehaviorMissing { .. } => DiagCode::BEHAVIOR_MISSING_AT_RUNTIME,
        RunFault::CharacterMissing { .. } => DiagCode::CHARACTER_MISSING,
    }
}

pub fn code_for_step_fault(fault: &StepFault) -> DiagCode {
    match fault {
        StepFault::NonFinite { .. } => DiagCode::NONFINITE_STATE,
        StepFault::StalePatch { .. } => DiagCode::PATCH_STALE_REVISION,
        StepFault::EntityCapacity => DiagCode::ENTITY_CAPACITY_EXCEEDED,
    }
}

pub fn code_for_replay_error(err: &ReplayError) -> DiagCode {
    match err {
        ReplayError::TickOutOfRange { .. } => DiagCode::REPLAY_TICK_OUT_OF_RANGE,
        ReplayError::InvalidScene => DiagCode::REPLAY_INVALID_SCENE,
        ReplayError::Step { .. } => DiagCode::REPLAY_STEP_FAULT,
        ReplayError::Desync { .. } => DiagCode::REPLAY_DESYNC,
    }
}

pub fn all_codes() -> &'static [CodeDoc] {
    CATALOG
}

/// Reference text returned by [`explain_code`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplanationDoc {
    /// `RULE_0062`, `component:character`, `op:set_component`, `guard:require_grounded`.
    pub id: String,
    /// `code`, `component`, `op`, or `guard`.
    pub kind: &'static str,
    pub title: String,
    pub severity: Option<Severity>,
    pub summary: String,
    /// JSON-shaped schema or example.
    pub schema: String,
    pub fix_hint: String,
}

const COMPONENT_DOCS: &[(&str, &str, &str)] = &[
    (
        "name",
        "Stable key and tags. Authored through the entity key and `tags`.",
        r#"{"key":"string","tags":["string"]}"#,
    ),
    (
        "transform",
        "Position (m), rotation (unit quaternion xyzw) and scale.",
        r#"{"pos":[0,0,0],"rot":[0,0,0,1],"scale":[1,1,1]}"#,
    ),
    (
        "parent",
        "Link to the parent entity. Authored through `parent`.",
        r#"{"parent":"entity key"}"#,
    ),
    (
        "velocity",
        "Runtime linear velocity (m/s). Never authored.",
        r#"{"lin":[0,0,0]}"#,
    ),
    (
        "collider",
        "Collision shape. Solid boxes block characters.",
        r#"{"shape":"box|capsule|sphere","half_extents":[0.5,0.5,0.5],"radius":0.3,"half_height":0.9,"solid":true}"#,
    ),
    (
        "character",
        "Kinematic capsule character; half_height is center to tip.",
        r#"{"move_speed":4.0,"jump_speed":5.0,"gravity":9.81,"radius":0.3,"half_height":0.9,"step_height":0.3}"#,
    ),
    (
        "character_runtime",
        "Runtime grounding and jump bookkeeping. Never authored.",
        r#"{"grounded":true,"ground_gap_mm":0,"last_ledge_gap_mm":0,"air_ticks":0,"jump":null}"#,
    ),
    (
        "trigger",
        "Axis-aligned trigger volume; entering fires on_trigger_enter.",
        r#"{"half_extents":[0.5,0.5,0.5],"event_tag":"goal"}"#,
    ),
    (
        "ui",
        "Screen-space node; modal nodes capture every action below them.",
        r#"{"node_id":"pause_modal","rect_px":[0,0,1280,720],"z_layer":10,"visible":true,"modal":true,"captures":["cancel"]}"#,
    ),
    (
        "light",
        "Point, spot or directional light.",
        r#"{"kind":"point|spot|directional","color":[1,1,1],"intensity":10.0,"range":8.0,"cone_deg":30.0,"shadows":false}"#,
    ),
    (
        "mesh",
        "Render mesh reference.",
        r#"{"asset":"meshes/block","visible":true}"#,
    ),
    (
        "behavior",
        "Name of a behavior in `behaviors`.",
        r#""behavior name""#,
    ),
    (
        "behavior_runtime",
        "Per-rule last firing tick. Never authored.",
        r#"{"last_fired":[-1]}"#,
    ),
    ("vars", "Named integer variables.", r#"{"score":0}"#),
    (
        "smart_object",
        "Interaction station slots; claims pick the nearest free slot whose activity matches a dot-prefix.",
        r#"{"slots":[{"slot_id":"front","activity_tag":"interact.station.repair","entry_offset_mm":[0,0,800],"claim_radius_mm":1500,"active_ticks":60,"required_tag_prefix":"role.crew","blocked_tag_prefix":"status.immobilized","granted_tag":"status.repaired","cue_tag":"cue.effect.spark"}]}"#,
    ),
    (
        "smart_object_runtime",
        "Per-slot claim state. Never authored.",
        r#"{"slots":[{"claimed_by":null,"expires_tick":0,"enabled":true}]}"#,
    ),
];

const OP_DOCS: &[(&str, &str, &str)] = &[
    (
        "add_entity",
        "Adds a new entity with a full record.",
        r#"{"op":"add_entity","id":"pad_c","record":{"components":{"transform":{"pos":[0,0,0]}}}}"#,
    ),
    (
        "remove_entity",
        "Removes an entity; `recursive` also removes descendants.",
        r#"{"op":"remove_entity","id":"pad_c","recursive":false}"#,
    ),
    (
        "set_component",
        "Replaces a component; `merge` changes only listed fields.",
        r#"{"op":"set_component","id":"actor","component":"character","value":{"jump_speed":6.0},"merge":true}"#,
    ),
    (
        "remove_component",
        "Removes one component.",
        r#"{"op":"remove_component","id":"lamp","component":"light"}"#,
    ),
    (
        "reparent",
        "Sets or clears the parent.",
        r#"{"op":"reparent","id":"goal_zone","parent":"ledge_b"}"#,
    ),
    (
        "attach_behavior",
        "Binds an entity to a behavior.",
        r#"{"op":"attach_behavior","id":"actor","behavior":"hopper"}"#,
    ),
    (
        "define_behavior",
        "Defines, replaces (or with null removes) a behavior.",
        r#"{"op":"define_behavior","name":"hopper","def":{"rules":[]}}"#,
    ),
];

fn guard_schema(code: GuardCode) -> (&'static str, &'static str) {
    match code {
        GuardCode::Grounded => (
            "Passes when grounded or the foot gap is at most max_gap_mm. Margin in mm.",
            r#"{"require_grounded":{"max_gap_mm":0}}"#,
        ),
        GuardCode::VarAtLeast => (
            "Passes when var >= value. Margin in counts.",
            r#"{"require_var_at_least":{"var":"keys","value":1}}"#,
        ),
        GuardCode::Tag => (
            "Passes when the entity holds the tag. Margin -1 on failure.",
            r#"{"require_tag":{"tag":"player"}}"#,
        ),
        GuardCode::CooldownReady => (
            "Passes when the rule last fired at least `ticks` ago. Margin in ticks.",
            r#"{"require_cooldown_ready":{"ticks":30}}"#,
        ),
        GuardCode::TagPrefix => (
            "Passes when a tag equals the prefix or extends it by dot segments. Margin -1 on failure.",
            r#"{"require_tag_prefix":{"prefix":"role.crew"}}"#,
        ),
        GuardCode::TagBlocked => (
            "Fails when a tag equals the prefix or extends it by dot segments. Margin -1 on failure.",
            r#"{"block_tag_prefix":{"prefix":"status.immobilized"}}"#,
        ),
        GuardCode::None => ("No guard.", "{}"),
    }
}

/// Explains a diagnostic by ID or symbolic name, or explains `component:<name>`,
/// `op:<name>` or `guard:<name>`.
pub fn explain_code(query: &str) -> Option<ExplanationDoc> {
    let q = query.trim();
    if let Some(name) = q.strip_prefix("component:") {
        let (n, summary, schema) = COMPONENT_DOCS.iter().find(|(n, _, _)| *n == name)?;
        debug_assert!(COMPONENT_NAMES.contains(n));
        return Some(ExplanationDoc {
            id: format!("component:{n}"),
            kind: "component",
            title: n.to_string(),
            severity: None,
            summary: summary.to_string(),
            schema: schema.to_string(),
            fix_hint: "Edit with a `set_component` patch using this schema.".into(),
        });
    }
    if let Some(name) = q.strip_prefix("op:") {
        let (n, summary, schema) = OP_DOCS.iter().find(|(n, _, _)| *n == name)?;
        debug_assert!(ScenePatchOp::NAMES.contains(n));
        return Some(ExplanationDoc {
            id: format!("op:{n}"),
            kind: "op",
            title: n.to_string(),
            severity: None,
            summary: summary.to_string(),
            schema: schema.to_string(),
            fix_hint: "Submit inside a patch; the patch applies atomically or not at all.".into(),
        });
    }
    if let Some(name) = q.strip_prefix("guard:") {
        let code = [
            GuardCode::Grounded,
            GuardCode::VarAtLeast,
            GuardCode::Tag,
            GuardCode::CooldownReady,
            GuardCode::TagPrefix,
            GuardCode::TagBlocked,
        ]
        .into_iter()
        .find(|g| g.name() == name || g.name().strip_prefix("require_") == Some(name))?;
        let (summary, schema) = guard_schema(code);
        return Some(ExplanationDoc {
            id: format!("guard:{}", code.name()),
            kind: "guard",
            title: code.name().into(),
            severity: None,
            summary: summary.into(),
            schema: schema.into(),
            fix_hint: format!(
                "A rejection reports a signed margin in {}; below 0 fails by its absolute value.",
                code.unit()
            ),
        });
    }
    let doc = CATALOG
        .iter()
        .find(|d| d.id.eq_ignore_ascii_case(q) || d.name.eq_ignore_ascii_case(q))?;
    Some(ExplanationDoc {
        id: doc.id.into(),
        kind: "code",
        title: doc.name.into(),
        severity: Some(doc.severity),
        summary: doc.summary.into(),
        schema: format!("{{\"code\":\"{}\",\"sev\":\"{}\",\"entity\":\"key\",\"path\":\"#/pointer\",\"msg\":\"...\"}}", doc.id, doc.severity.as_str()),
        fix_hint: format!("{} {}", doc.cause, doc.fix),
    })
}

/// Every component, op and guard key `explain_code` accepts besides codes.
pub fn explain_topics() -> Vec<String> {
    let mut v: Vec<String> = COMPONENT_DOCS
        .iter()
        .map(|(n, _, _)| format!("component:{n}"))
        .collect();
    v.extend(OP_DOCS.iter().map(|(n, _, _)| format!("op:{n}")));
    v.extend(
        [
            GuardCode::Grounded,
            GuardCode::VarAtLeast,
            GuardCode::Tag,
            GuardCode::CooldownReady,
            GuardCode::TagPrefix,
            GuardCode::TagBlocked,
        ]
        .iter()
        .map(|g| format!("guard:{}", g.name())),
    );
    v
}
