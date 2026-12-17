//! Schemas and catalogs behind `resources/read`; they cost tokens only on
//! request.

use serde_json::{json, Value};
use strata_observe::{all_codes, explain_code};
use strata_world::{scene::COMPONENT_KEYS, ScenePatchOp};

const RESOURCES: [(&str, &str); 5] = [
    (
        "strata://schema/scene",
        "SceneDoc and authored component schemas",
    ),
    ("strata://schema/patch", "The seven ScenePatchOp variants"),
    (
        "strata://schema/behavior",
        "Behavior triggers, guards and actions",
    ),
    (
        "strata://schema/play",
        "PlayScenario scripted inputs and goals",
    ),
    ("strata://codes", "Every RULE_/PROJ_/RUN_ diagnostic code"),
];

pub fn list() -> Value {
    json!({ "resources": RESOURCES.iter().map(|(uri, d)| json!({
        "uri": uri, "name": uri.trim_start_matches("strata://"), "description": d, "mimeType": "application/json",
    })).collect::<Vec<_>>() })
}

fn schema(topic: &str) -> Value {
    explain_code(topic).map_or(
        Value::Null,
        |d| json!({ "summary": d.summary, "schema": d.schema }),
    )
}

pub fn read(uri: &str) -> Option<String> {
    let v = match uri {
        "strata://schema/scene" => json!({
            "doc": { "version": 1, "name": "string", "seed": 0, "actions": ["string"],
                     "entities": { "<key>": { "parent": "key?", "tags": ["string"], "components": {} } },
                     "behaviors": { "<name>": "strata://schema/behavior" } },
            "keys": "[a-z0-9_#./-], 1..=64 bytes",
            "components": COMPONENT_KEYS.iter().filter(|k| **k != "tags" && **k != "behavior" && **k != "vars")
                .map(|k| (k.to_string(), schema(&format!("component:{k}")))).collect::<serde_json::Map<_, _>>(),
            "ui": { "node_id": "string", "rect_px": [0, 0, 100, 40], "z_layer": 0, "visible": true, "modal": false, "captures": ["action"] },
            "character": { "move_speed": 4.0, "jump_speed": 5.0, "gravity": 9.81, "radius": 0.3, "half_height": 0.9, "step_height": 0.3 },
            "trigger": { "half_extents": [0.5, 0.5, 0.5], "event_tag": "string" },
            "light": { "kind": "point|spot|directional", "color": [1, 1, 1], "intensity": 0.0, "range": 0.0, "cone_deg": 0.0, "shadows": false },
            "behavior": "behavior name", "vars": { "<name>": 0 },
        }),
        "strata://schema/patch" => json!({
            "ops": ScenePatchOp::NAMES.iter().map(|n| (n.to_string(), schema(&format!("op:{n}"))))
                .collect::<serde_json::Map<_, _>>(),
            "atomic": "A patch applies fully or not at all; a rejection names the op pointer and code.",
        }),
        "strata://schema/behavior" => json!({
            "def": { "vars": { "<name>": 0 }, "rules": [ { "id": "string", "on": "<trigger>", "guards": ["<guard>"], "do": ["<action>"] } ] },
            "triggers": [
                { "on_action": { "action": "jump", "edge": "press|release" } },
                { "on_trigger_enter": { "tag": "string?" } },
                { "on_tick": { "every": 1 } },
                { "on_external_event": { "channel": "string" } },
            ],
            "guards": [
                { "require_grounded": { "max_gap_mm": 0 } },
                { "require_var_at_least": { "var": "string", "value": 0 } },
                { "require_tag": { "tag": "string" } },
                { "require_cooldown_ready": { "ticks": 0 } },
            ],
            "actions": [
                { "character_jump": {} },
                { "character_move_axes": { "scale_milli": 1000 } },
                { "set_var": { "var": "string", "value": 0, "from_payload": false } },
                { "add_var": { "var": "string", "delta": 1, "from_payload": false } },
                { "set_ui_visible": { "node": "node_id", "visible": false } },
                { "emit_event": { "channel": "string", "payload": 0 } },
                { "despawn_self": {} },
                { "teleport": { "pos": [0, 0, 0] } },
            ],
        }),
        "strata://schema/play" => json!({
            "scenario": { "seed": "u64?", "max_ticks": 240,
                "inputs": [ { "tick": 0, "press": ["action"], "release": ["action"], "axes": [1, 0, 0],
                              "external": [ { "channel": "string", "target": "key?", "payload_i64": 0, "label": "string" } ] } ],
                "goals": ["<goal>"] },
            "goals": [
                { "reach_trigger": { "entity": "key", "trigger": "key" } },
                { "var_at_least": { "entity": "key", "var": "string", "value": 1 } },
                { "entity_near": { "entity": "key", "target": "key", "within_mm": 500 } },
                { "action_consumed_by_gameplay": { "action": "string", "tick": "u64?" } },
                "no_runtime_faults",
            ],
            "axes": "Held until the next scripted value. Ticks are relative to the scenario start.",
        }),
        "strata://codes" => json!(all_codes().iter().map(|d| json!({
            "id": d.id, "name": d.name, "sev": d.severity.as_str(), "summary": d.summary, "fix": d.fix,
        })).collect::<Vec<_>>()),
        _ => return None,
    };
    Some(v.to_string())
}
