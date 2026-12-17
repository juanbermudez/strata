#![allow(dead_code)]
//! Neutral test course: an actor, a ground slab, an elevated ledge with a goal
//! zone on top, and a modal pause panel.

use serde_json::json;
use strata_world::{SceneDoc, TickInputs, TickReport, World};

pub const GRAVITY: f32 = 9.81;
pub const JUMP_SPEED: f32 = 5.0;
pub const LEDGE_X: f32 = 3.5;
pub const LEDGE_HALF_X: f32 = 2.0;

/// Analytic apex rise of the default jump in meters.
pub fn apex_rise(jump_speed: f32) -> f32 {
    jump_speed * jump_speed / (2.0 * GRAVITY)
}

/// Course whose ledge top sits `ledge_over_apex_m` above the actor's jump apex.
pub fn course(ledge_over_apex_m: f32, modal_visible: bool) -> SceneDoc {
    let top = apex_rise(JUMP_SPEED) + ledge_over_apex_m;
    let doc = json!({
        "version": 1,
        "name": "course",
        "seed": 7,
        "actions": ["jump", "cancel", "ping"],
        "behaviors": {
            "hopper": {
                "vars": { "score": 0 },
                "rules": [
                    { "id": "move", "on": { "on_tick": {} }, "do": [ { "character_move_axes": {} } ] },
                    { "id": "jump", "on": { "on_action": { "action": "jump" } },
                      "guards": [ { "require_grounded": {} } ],
                      "do": [ { "character_jump": {} } ] },
                    { "id": "score", "on": { "on_external_event": { "channel": "decision" } },
                      "do": [ { "set_var": { "var": "score", "from_payload": true } } ] },
                    { "id": "goal", "on": { "on_trigger_enter": { "tag": "goal" } },
                      "do": [ { "add_var": { "var": "goals", "delta": 1 } } ] }
                ]
            },
            "modal_close": {
                "rules": [
                    { "id": "close", "on": { "on_action": { "action": "cancel" } },
                      "do": [ { "set_ui_visible": { "node": "pause_modal", "visible": false } } ] }
                ]
            }
        },
        "entities": {
            "actor": {
                "tags": ["player"],
                "components": {
                    "transform": { "pos": [0.0, 0.9001, 0.0] },
                    "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                    "character": { "move_speed": 4.0, "jump_speed": JUMP_SPEED, "gravity": GRAVITY,
                                   "radius": 0.3, "half_height": 0.9, "step_height": 0.3 },
                    "behavior": "hopper"
                }
            },
            "ground": {
                "components": {
                    "transform": { "pos": [0.0, -0.5, 0.0] },
                    "collider": { "shape": "box", "half_extents": [20.0, 0.5, 20.0] }
                }
            },
            "ledge_b": {
                "components": {
                    "transform": { "pos": [LEDGE_X, top * 0.5, 0.0] },
                    "collider": { "shape": "box", "half_extents": [LEDGE_HALF_X, top * 0.5, 1.0] }
                }
            },
            "goal_zone": {
                "components": {
                    "transform": { "pos": [LEDGE_X, top + 0.5, 0.0] },
                    "trigger": { "half_extents": [0.4, 0.5, 0.4], "event_tag": "goal" }
                }
            },
            "pause_modal": {
                "components": {
                    "ui": { "node_id": "pause_modal", "rect_px": [0, 0, 1280, 720], "z_layer": 10,
                            "visible": modal_visible, "modal": true, "captures": ["cancel"] },
                    "behavior": "modal_close"
                }
            },
            "lamp": {
                "components": {
                    "transform": { "pos": [0.0, 4.0, 0.0] },
                    "light": { "kind": "point", "intensity": 30.0, "range": 12.0 }
                }
            }
        }
    });
    serde_json::from_value(doc).expect("course decodes")
}

/// Holds +x and presses `jump` at `jump_tick`.
pub fn run_toward_ledge(t: u64, jump_tick: u64, jump: u16) -> TickInputs {
    let inputs = TickInputs::new().with_axes([1.0, 0.0, 0.0]);
    if t == jump_tick {
        inputs.press(jump)
    } else {
        inputs
    }
}

pub fn step_n(world: &mut World, n: u64, mut f: impl FnMut(u64) -> TickInputs) -> Vec<TickReport> {
    (0..n)
        .map(|_| {
            let t = world.tick();
            world.step(&f(t)).expect("step")
        })
        .collect()
}
