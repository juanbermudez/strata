//! End-to-end proofs for `strata mcp` and `strata tool`: an agent builds,
//! breaks, diagnoses and fixes a small 3D platform course using MCP calls
//! only.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{json, Value};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "strata-mcp-{}-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A stdio MCP client driving one `strata mcp` process.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    notifications: Vec<Value>,
    /// Raw bytes of the most recent response line.
    last_line: String,
}

impl Mcp {
    fn start(project: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_strata"))
            .args(["mcp", "--project", project.to_str().unwrap()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Self {
            child,
            stdin,
            stdout,
            next_id: 0,
            notifications: Vec::new(),
            last_line: String::new(),
        };
        let init = mcp.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }),
        );
        assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
        writeln!(
            mcp.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        mcp
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(
                self.stdout.read_line(&mut line).unwrap() > 0,
                "server closed"
            );
            let v: Value = serde_json::from_str(&line).unwrap();
            if v.get("id") == Some(&json!(id)) {
                self.last_line = line.trim_end().to_string();
                return v;
            }
            assert!(v.get("id").is_none(), "unexpected response {v}");
            self.notifications.push(v);
        }
    }

    /// `tools/call`; returns `(text, isError)`.
    fn call_raw(&mut self, name: &str, args: Value) -> (String, bool) {
        let r = self.request("tools/call", json!({ "name": name, "arguments": args }));
        let result = &r["result"];
        assert!(result.is_object(), "{name}: {r}");
        (
            result["content"][0]["text"].as_str().unwrap().to_string(),
            result["isError"].as_bool().unwrap(),
        )
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let (text, is_error) = self.call_raw(name, args);
        assert!(!is_error, "{name} failed: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn call_err(&mut self, name: &str, args: Value) -> Value {
        let (text, is_error) = self.call_raw(name, args);
        assert!(is_error, "{name} should fail: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn tool_names(&mut self) -> Vec<String> {
        let r = self.request("tools/list", json!({}));
        r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn list_changed(&mut self) -> usize {
        self.notifications
            .iter()
            .filter(|n| n["method"] == "notifications/tools/list_changed")
            .count()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `strata tool <name> --project DIR --args JSON`; returns stdout without the
/// trailing newline.
fn cli_tool(project: &Path, name: &str, args: &Value) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args([
            "tool",
            name,
            "--project",
            project.to_str().unwrap(),
            "--args",
            &args.to_string(),
        ])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    text.strip_suffix('\n').unwrap_or(&text).to_string()
}

#[test]
fn schema_budget_and_alias_parity() {
    let dir = TempDir::new();
    let mut mcp = Mcp::start(&dir.0);

    // 12 core tools within the 7,200 B budget.
    let names = mcp.tool_names();
    let bytes = mcp.last_line.len();
    assert_eq!(
        names,
        [
            "project_init",
            "scene_read",
            "scene_patch",
            "scene_revert",
            "behavior_write",
            "critic_check",
            "critic_play",
            "play_step",
            "play_query",
            "play_fates",
            "explain_code",
            "tools_enable",
        ]
    );
    assert!(bytes <= 7200, "tools/list response is {bytes} B");

    // Dotted and snake names reach the same handler.
    mcp.call("project.init", json!({ "actions": ["jump", "ui_cancel"] }));
    let (dotted, _) = mcp.call_raw("explain.code", json!({ "code": "RULE_0062" }));
    let (snake, _) = mcp.call_raw("explain_code", json!({ "code": "RULE_0062" }));
    assert_eq!(dotted, snake);
    assert!(dotted.contains("gap_exceeds_jump_envelope"));

    // tools.enable unlocks a toolset and announces the change.
    let enabled = mcp.call("tools.enable", json!({ "toolsets": ["net"] }));
    assert_eq!(enabled["enabled"], json!(["net"]));
    assert_eq!(mcp.list_changed(), 1);
    let names = mcp.tool_names();
    assert_eq!(names.len(), 16);
    assert!(names.contains(&"net_rollback_selftest".to_string()));
    // A first direct call auto-enables its toolset.
    mcp.call("ui.tree", json!({}));
    assert_eq!(mcp.list_changed(), 2);
    assert_eq!(mcp.tool_names().len(), 18);
    mcp.call("tools_enable", json!({ "toolsets": ["profile", "render"] }));
    assert_eq!(mcp.tool_names().len(), 31);

    // Unknown tool: JSON-RPC invalid params.
    let r = mcp.request("tools/call", json!({ "name": "nope", "arguments": {} }));
    assert_eq!(r["error"]["code"], -32602);

    // Resources hold the schemas.
    let r = mcp.request("resources/list", json!({}));
    assert_eq!(r["result"]["resources"].as_array().unwrap().len(), 5);
    let r = mcp.request("resources/read", json!({ "uri": "strata://schema/patch" }));
    assert!(r["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("set_component"));

    // `strata tool` prints the exact bytes of MCP tools/call (INV-24).
    mcp.call(
        "scene_patch",
        json!({ "ops": [ { "op": "add_entity", "id": "ground", "record": { "components": {
            "transform": { "pos": [0.0, -0.5, 0.0] },
            "collider": { "shape": "box", "half_extents": [20.0, 0.5, 20.0] } } } } ] }),
    );
    for (name, args) in [
        ("explain.code", json!({ "code": "RULE_0062" })),
        ("scene.read", json!({})),
        ("scene_read", json!({ "summary": true })),
        ("scene_read", json!({ "diff_from": 0 })),
        ("critic.check", json!({})),
        ("critic_check_ui", json!({})),
        ("render_stats", json!({})),
        ("render_cluster_preview", json!({ "lights": 256 })),
        ("net_rollback_selftest", json!({ "peers": 3, "ticks": 60 })),
    ] {
        let (mcp_text, _) = mcp.call_raw(name, args.clone());
        assert_eq!(cli_tool(&dir.0, name, &args), mcp_text, "{name} {args}");
    }
}

/// Analytic apex rise of a jump in meters.
fn apex_rise(jump_speed: f32, gravity: f32) -> f32 {
    jump_speed * jump_speed / (2.0 * gravity)
}

fn blame_of(verdict: &Value, goal: usize) -> String {
    verdict["goals"][goal]["blame"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[test]
fn agent_builds_and_debugs_3d_game_end_to_end() {
    let dir = TempDir::new();
    let mut mcp = Mcp::start(&dir.0);

    // 1. Project skeleton.
    let init = mcp.call(
        "project_init",
        json!({ "name": "course", "actions": ["jump", "ui_cancel"] }),
    );
    assert_eq!(init["created"], true);
    assert_eq!(init["rev"], 0);
    for path in ["strata.project.json", "scenes/main.scene.json"] {
        assert!(dir.0.join(path).is_file(), "{path}");
    }
    for path in ["scenes", "behaviors", "plays"] {
        assert!(dir.0.join(path).is_dir(), "{path}");
    }
    // Opening again never overwrites.
    assert_eq!(mcp.call("project_init", json!({}))["created"], false);

    // 2. Level geometry: the ledge top sits 140 mm above the default jump apex,
    //    and a modal panel is accidentally open and captures `jump`.
    let (gravity, jump_speed) = (9.81f32, 5.0f32);
    let top = apex_rise(jump_speed, gravity) + 0.140;
    let built = mcp.call(
        "scene.patch",
        json!({ "expect_rev": 0, "label": "build course", "ops": [
            { "op": "add_entity", "id": "ground", "record": { "components": {
                "transform": { "pos": [0.0, -0.5, 0.0] },
                "collider": { "shape": "box", "half_extents": [20.0, 0.5, 20.0] } } } },
            { "op": "add_entity", "id": "actor", "record": { "tags": ["player"], "components": {
                "transform": { "pos": [0.0, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": { "move_speed": 4.0, "jump_speed": jump_speed, "gravity": gravity,
                               "radius": 0.3, "half_height": 0.9, "step_height": 0.3 } } } },
            { "op": "add_entity", "id": "ledge_b", "record": { "components": {
                "transform": { "pos": [3.5, top * 0.5, 0.0] },
                "collider": { "shape": "box", "half_extents": [2.0, top * 0.5, 1.0] } } } },
            { "op": "add_entity", "id": "goal_zone", "record": { "components": {
                "transform": { "pos": [3.5, top + 0.5, 0.0] },
                "trigger": { "half_extents": [0.4, 0.5, 0.4], "event_tag": "goal" } } } },
            { "op": "add_entity", "id": "pause_modal", "record": { "components": {
                "ui": { "node_id": "pause_modal", "rect_px": [0, 0, 1280, 720], "z_layer": 10,
                        "visible": true, "modal": true, "captures": ["jump"] } } } },
            { "op": "add_entity", "id": "lamp", "record": { "components": {
                "transform": { "pos": [0.0, 4.0, 0.0] },
                "light": { "kind": "point", "intensity": 30.0, "range": 12.0 } } } }
        ] }),
    );
    assert_eq!(built["rev"], 1);
    assert_eq!(built["touched"].as_array().unwrap().len(), 6);
    // A bad op is rejected atomically with a pointer and a code.
    let bad = mcp.call_err(
        "scene_patch",
        json!({ "ops": [ { "op": "set_component", "id": "ghost", "component": "ui", "value": {} } ] }),
    );
    assert_eq!(
        (bad["error"].as_str(), bad["code"].as_str()),
        (Some("patch_rejected"), Some("RULE_0013"))
    );
    assert_eq!(bad["errors"][0]["path"], "/ops/0");

    // 3. Behaviors: movement, jump and a goal counter on the actor; a close
    //    rule on the modal.
    let hopper = mcp.call(
        "behavior_write",
        json!({ "name": "hopper", "attach_to": ["actor"], "source": {
            "vars": { "goals": 0 },
            "rules": [
                { "id": "move", "on": { "on_tick": {} }, "do": [ { "character_move_axes": {} } ] },
                { "id": "jump", "on": { "on_action": { "action": "jump" } },
                  "guards": [ { "require_grounded": {} } ], "do": [ { "character_jump": {} } ] },
                { "id": "goal", "on": { "on_trigger_enter": { "tag": "goal" } },
                  "do": [ { "add_var": { "var": "goals", "delta": 1 } } ] }
            ] } }),
    );
    assert_eq!(
        (hopper["rev"].as_u64(), hopper["rules"].as_u64()),
        (Some(2), Some(3))
    );
    assert!(dir.0.join("behaviors/hopper.behavior.json").is_file());
    mcp.call(
        "behavior.write",
        json!({ "name": "modal_close", "attach_to": "pause_modal", "source": { "rules": [
            { "id": "close", "on": { "on_action": { "action": "ui_cancel" } },
              "do": [ { "set_ui_visible": { "node": "pause_modal", "visible": false } } ] } ] } }),
    );

    // 4. Static critic: no errors; warnings point at the modal and the gap.
    let checked = mcp.call("critic_check", json!({}));
    assert_eq!(checked["errors"], 0, "{checked}");
    let codes: Vec<&str> = checked["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].as_str().unwrap())
        .collect();
    assert!(
        codes.contains(&"RULE_0042") && codes.contains(&"RULE_0062"),
        "{codes:?}"
    );

    // 5. Playtest: the modal eats the jump.
    let scenario = json!({
        "seed": 11, "max_ticks": 240,
        "inputs": [ { "tick": 0, "axes": [1.0, 0.0, 0.0] }, { "tick": 30, "press": ["jump"] } ],
        "goals": [
            { "reach_trigger": { "entity": "actor", "trigger": "goal_zone" } },
            { "var_at_least": { "entity": "actor", "var": "goals", "value": 1 } },
            "no_runtime_faults"
        ]
    });
    let v1 = mcp.call(
        "critic_play",
        json!({ "scenario": scenario, "save": "jump_to_goal" }),
    );
    assert_eq!(v1["pass"], false);
    assert_eq!(
        blame_of(&v1, 0),
        "Action 'jump' at tick 30 was ConsumedByUi('pause_modal', layer=10)"
    );
    assert!(dir.0.join("plays/jump_to_goal.play.json").is_file());
    let fates = mcp.call("play_fates", json!({ "action": "jump" }));
    assert_eq!(fates["source"], "critic");
    let row = &fates["rows"][0];
    assert_eq!(
        (&row[0], &row[2], &row[4], &row[5]),
        (
            &json!(30),
            &json!("jump"),
            &json!("consumed_by_ui"),
            &json!("pause_modal")
        )
    );
    assert_eq!(row[6]["layer"], 10);
    // The same fate in the live world.
    let step = mcp.call(
        "play_step",
        json!({ "ticks": 5, "inputs": [ { "tick": 2, "press": ["jump"] } ] }),
    );
    assert_eq!(step["blocked"][0][4], "consumed_by_ui");
    let live = mcp.call("play.fates", json!({}));
    assert_eq!(
        (live["source"].as_str(), live["rows"][0][5].as_str()),
        (Some("play"), Some("pause_modal"))
    );
    let routes = mcp.call("ui_tree", json!({}));
    assert_eq!(routes["routes"]["jump"], "pause_modal");

    // 6. Hide the modal. Now the jump fires but falls 140 mm short of the ledge.
    let hidden = mcp.call(
        "scene_patch",
        json!({ "expect_rev": 3, "label": "hide modal", "ops": [
            { "op": "set_component", "id": "pause_modal", "component": "ui", "value": { "visible": false }, "merge": true } ] }),
    );
    assert_eq!(hidden["rev"], 4);
    assert_eq!(hidden["live_tick"], 5, "the live world queues the edit");
    let v2 = mcp.call("critic_play", json!({ "scenario": "jump_to_goal" }));
    assert_eq!(v2["pass"], false);
    let blame = blame_of(&v2, 0);
    assert!(
        blame.starts_with("Jump from 'actor' missed 'ledge_b' top by -1"),
        "{blame}"
    );
    let jump = &v2["jumps"][0];
    assert_eq!(
        (jump["actor"].as_str(), jump["target"].as_str()),
        (Some("actor"), Some("ledge_b"))
    );
    let gap = jump["vertical_gap_mm"].as_i64().unwrap();
    assert!((gap + 140).abs() <= 2, "vertical gap {gap} mm");
    assert_eq!(
        blame,
        format!("Jump from 'actor' missed 'ledge_b' top by {gap} mm vertical")
    );
    assert_eq!(v2["goals"][2]["pass"], true, "no runtime faults");

    // 7. Raise jump_speed; check revert and stale-revision handling on the way.
    let fast = json!([ { "op": "set_component", "id": "actor", "component": "character",
                         "value": { "jump_speed": 6.0 }, "merge": true } ]);
    assert_eq!(
        mcp.call("scene_patch", json!({ "ops": fast, "label": "raise jump" }))["rev"],
        5
    );
    let reverted = mcp.call("scene.revert", json!({ "to_rev": 4 }));
    assert_eq!(
        (reverted["rev"].as_u64(), reverted["reverted_ops"].as_u64()),
        (Some(6), Some(1))
    );
    assert_eq!(
        mcp.call("critic_play", json!({ "scenario": "jump_to_goal" }))["pass"],
        false
    );
    let stale = mcp.call_err("scene_patch", json!({ "ops": fast, "expect_rev": 5 }));
    assert_eq!(
        (stale["code"].as_str(), stale["have"].as_u64()),
        (Some("RUN_0020"), Some(6))
    );
    let repatched = mcp.call(
        "scene_patch",
        json!({ "ops": fast, "expect_rev": 6, "label": "raise jump" }),
    );
    assert_eq!(repatched["rev"], 7);
    let v3 = mcp.call(
        "critic_play",
        json!({ "scenario": "jump_to_goal", "expect_rev": 7 }),
    );
    assert_eq!(v3["pass"], true, "{v3}");
    let goals = v3["goals"].as_array().unwrap();
    assert_eq!(goals.len(), 3);
    assert!(
        goals
            .iter()
            .all(|g| g["pass"] == true && g["blame"].is_null()),
        "{v3}"
    );
    assert!(v3["blame"].as_array().unwrap().is_empty());
    let swept = mcp.call(
        "critic_play",
        json!({ "scenario": "jump_to_goal", "seeds": [1, 2, 3] }),
    );
    assert_eq!(swept["passed"], 3);
    assert_eq!(
        mcp.call("critic_check", json!({ "only": ["RULE_0062"] }))["findings"],
        json!([])
    );

    // The live world admits the queued edits and its tape replays exactly.
    let step = mcp.call("play_step", json!({ "ticks": 3, "select": "vars" }));
    assert_eq!(step["edits"], 4);
    assert_eq!(step["s"][0], 7);
    let replay = mcp.call("replay_verify", json!({}));
    assert_eq!(replay["ok"], true, "{replay}");
    let blame = mcp.call("profile_blame", json!({ "by": "phase" }));
    assert!(!blame["rows"].as_array().unwrap().is_empty());

    // A fresh `strata tool` process rebuilds the same revision from the journal.
    let args = json!({ "summary": true });
    let (mcp_text, _) = mcp.call_raw("scene_read", args.clone());
    assert_eq!(cli_tool(&dir.0, "scene.read", &args), mcp_text);
    assert!(mcp_text.contains("\"rev\":7"));

    // 8. Networking checks through the same server.
    let rollback = mcp.call("net_rollback_selftest", json!({ "peers": 4, "ticks": 240 }));
    assert_eq!(rollback["converged"], true, "{rollback}");
    assert_eq!(rollback["digest"], rollback["reference"]);
    assert!(rollback["rolled_back_ticks"].as_u64().unwrap() > 0);
    let relay = mcp.call("net_relay_bench", json!({ "ticks": 30 }));
    assert_eq!(relay["sessions"], 5000);
    assert!(
        relay["provisioned_bytes"].as_u64().unwrap() < 25_000_000,
        "{relay}"
    );
    assert!(relay["inputs_per_sec"].as_f64().unwrap() > 0.0);
}

#[test]
fn relay_bench_cli_prints_footprint_and_rates() {
    let out = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args([
            "relay-bench",
            "--sessions",
            "5000",
            "--seats",
            "20",
            "--ticks",
            "30",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (v["sessions"].as_u64(), v["rooms"].as_u64()),
        (Some(5000), Some(250))
    );
    assert!(v["provisioned_bytes"].as_u64().unwrap() < 25_000_000);
    for key in [
        "inputs_per_sec",
        "datagrams_per_sec",
        "estimated_core_fraction",
    ] {
        assert!(v[key].as_f64().unwrap() > 0.0, "{key}");
    }
    let text = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args(["relay-bench", "--rooms", "10", "--ticks", "10"])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.starts_with("relay-bench sessions=200 rooms=10 seats=20 ticks=10\nprovisioned_bytes="),
        "{text}"
    );
    let bad = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args(["relay-bench", "--sessions", "5001"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}
