//! End-to-end proofs that the agent MCP server reaches every engine crate
//! through lazy toolsets while the default `tools/list` stays at the twelve
//! core tools, and that `strata tool` prints the same bytes as `tools/call`.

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
            "strata-gaps-{}-{}-{}",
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

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    notifications: Vec<Value>,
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
        mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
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
            self.notifications.push(v);
        }
    }

    fn call_raw(&mut self, name: &str, args: &Value) -> (String, bool) {
        let r = self.request("tools/call", json!({ "name": name, "arguments": args }));
        let result = &r["result"];
        assert!(result.is_object(), "{name}: {r}");
        (
            result["content"][0]["text"].as_str().unwrap().to_string(),
            result["isError"].as_bool().unwrap(),
        )
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let (text, is_error) = self.call_raw(name, &args);
        assert!(!is_error, "{name} failed: {text}");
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

    fn list_changed(&self) -> usize {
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

/// Calls over MCP, checks `strata tool` prints the same bytes, and parses.
fn parity(mcp: &mut Mcp, dir: &Path, name: &str, args: Value) -> Value {
    let (text, is_error) = mcp.call_raw(name, &args);
    assert!(!is_error, "{name} failed: {text}");
    assert_eq!(cli_tool(dir, name, &args), text, "{name}: CLI bytes differ");
    serde_json::from_str(&text).unwrap()
}

const NEW_TOOLS: [&str; 13] = [
    "render_meshlet_cull",
    "render_gi_probe",
    "render_cloud_sample",
    "vfx_schema",
    "vfx_list",
    "vfx_check",
    "vfx_render",
    "render_decal_drs_check",
    "net_gateway_selftest",
    "net_snapshot_delta",
    "anim_graph_step",
    "guest_wasm_run",
    "mind_step",
];

#[test]
fn default_list_stays_twelve_core_tools_and_toolsets_load_lazily() {
    let dir = TempDir::new();
    let mut mcp = Mcp::start(&dir.0);
    let names = mcp.tool_names();
    let bytes = mcp.last_line.len();
    println!("core tools/list: {} tools, {bytes} B", names.len());
    assert_eq!(names.len(), 12);
    assert!(bytes <= 7200, "tools/list is {bytes} B");
    assert!(NEW_TOOLS.iter().all(|t| !names.iter().any(|n| n == t)));

    // A first direct call through a dotted alias enables just that toolset.
    let step = mcp.call("anim.graph_step", json!({ "ticks": 2 }));
    assert_eq!(step["tick"], 2);
    assert_eq!(mcp.list_changed(), 1);
    let names = mcp.tool_names();
    assert_eq!(names.len(), 13);
    assert!(names.contains(&"anim_graph_step".to_string()));

    let enabled = mcp.call("tools_enable", json!({ "toolsets": ["guest", "mind"] }));
    assert_eq!(enabled["enabled"], json!(["anim", "guest", "mind"]));
    assert_eq!(mcp.tool_names().len(), 15);
    let all = mcp.call("tools.enable", json!({ "toolsets": ["all"] }));
    let names = mcp.tool_names();
    println!("all toolsets: {} tools", names.len());
    assert_eq!(all["listed"], 37);
    assert_eq!(names.len(), 37);
    for t in NEW_TOOLS {
        assert!(names.iter().any(|n| n == t), "{t} not listed");
    }
}

#[test]
fn render_probes_cover_meshlets_gi_clouds_decals_and_drs() {
    let dir = TempDir::new();
    let mut mcp = Mcp::start(&dir.0);

    let cull = parity(&mut mcp, &dir.0, "render_meshlet_cull", json!({}));
    let (a, b) = (&cull["frame_a"], &cull["frame_b"]);
    assert_eq!(a["phase1_retry"], 0, "no history: nothing deferred");
    assert!(b["phase1_retry"].as_u64().unwrap() > 0, "{cull}");
    assert_eq!(b["phase2_occluded"], b["phase1_retry"]);
    assert!(b["total_drawn"].as_u64() < a["total_drawn"].as_u64());
    assert!(cull["lod_levels"].as_u64().unwrap() > 1);

    let open = parity(&mut mcp, &dir.0, "render_gi_probe", json!({}));
    let blocked = parity(
        &mut mcp,
        &dir.0,
        "render_gi_probe",
        json!({ "occluder": true }),
    );
    let red = |v: &Value| v["irradiance"][0].as_f64().unwrap();
    assert!(red(&open) > 0.5, "{open}");
    assert!(red(&blocked) < red(&open) * 0.5, "{blocked}");

    let sky = parity(&mut mcp, &dir.0, "render_cloud_sample", json!({}));
    let t = sky["transmittance"].as_f64().unwrap();
    assert!(t > 0.0 && t < 1.0, "{sky}");
    assert_eq!(sky["entry_m"], 1500.0);
    let clear = parity(
        &mut mcp,
        &dir.0,
        "render_cloud_sample",
        json!({ "coverage": 0.0 }),
    );
    assert_eq!(clear["transmittance"], 1.0);

    let ok = parity(&mut mcp, &dir.0, "render_decal_drs_check", json!({}));
    let decals = &ok["decals"];
    assert_eq!(decals["accepted_decals"], 256);
    assert!(decals["visible_decals"].as_u64().unwrap() > 200, "{decals}");
    assert!(decals["assignments"].as_u64().unwrap() > 256);
    let drs = &ok["drs"];
    assert_eq!(drs["capture_locked"], true);
    assert_eq!(drs["first_saturated_frame"], Value::Null);
    assert!(drs["steady_ms"].as_f64().unwrap() <= 16.67 * 1.05, "{drs}");
    assert_eq!(drs["trace"][0], 0.92, "one slow frame drops 0.08 at once");
    let trace = drs["trace"].as_array().unwrap();
    assert!(trace[110..].iter().all(|s| *s == 1.0), "capture pins 1.0");
    let heavy = parity(
        &mut mcp,
        &dir.0,
        "render_decal_drs_check",
        json!({ "load_ms": 100.0, "decals": 16 }),
    );
    assert_eq!(heavy["drs"]["governed_scale"], 0.5);
    // 0.5 reached on frame 6; 30 pinned frames later the budget is saturated.
    assert_eq!(heavy["drs"]["first_saturated_frame"], 35);
}

#[test]
fn net_anim_and_guest_probes_round_trip() {
    let dir = TempDir::new();
    let mut mcp = Mcp::start(&dir.0);

    let gw = parity(
        &mut mcp,
        &dir.0,
        "net_gateway_selftest",
        json!({ "ticks": 6 }),
    );
    assert_eq!(gw["accept_key_ok"], true);
    assert_eq!(gw["ws_handshake_ok"], true);
    assert_eq!(gw["identical_payload_ticks"], 6);
    assert_eq!(gw["both_seats_relayed_ticks"], 6);
    assert_eq!(gw["datagrams_ingested"], 12);
    assert_eq!(gw["round_trip_ok"], true);

    let delta = parity(&mut mcp, &dir.0, "net_snapshot_delta", json!({}));
    println!("snapshot delta: {delta}");
    assert_eq!(delta["entities"], 500);
    assert_eq!(delta["hash_match"], true);
    assert!(delta["savings_pct"].as_f64().unwrap() > 85.0, "{delta}");

    let args = json!({ "ticks": 90, "speed": 3.0, "gesture_at": 5 });
    let anim = parity(&mut mcp, &dir.0, "anim_graph_step", args.clone());
    assert_eq!(
        anim["transitions"],
        json!([[5, "gesture"], [51, "locomotion"]])
    );
    assert!(anim["inertialized_ticks"].as_u64().unwrap() > 0);
    let events = anim["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e[1] == "contact" && e[2] == 7));
    assert!(events.iter().any(|e| e[1] == "step"));
    assert_eq!(anim["active_state"], "locomotion");
    let idle = parity(
        &mut mcp,
        &dir.0,
        "anim_graph_step",
        json!({ "ticks": 90, "speed": 0.0 }),
    );
    assert_ne!(
        idle["socket"]["pos"], anim["socket"]["pos"],
        "socket follows the pose"
    );
    assert_ne!(idle["state_hash"], anim["state_hash"]);
    assert_eq!(
        mcp.call("anim_graph_step", args)["state_hash"],
        anim["state_hash"]
    );

    let run = parity(&mut mcp, &dir.0, "guest_wasm_run", json!({}));
    assert_eq!(run["results"], json!([500500]));
    assert_eq!(run["trap"], Value::Null);
    assert_eq!(run["snapshot_restored"], true);
    let fuel = run["fuel_consumed"].as_u64().unwrap();
    // One unit of fuel short of the same call traps exactly at the limit.
    let starved = parity(
        &mut mcp,
        &dir.0,
        "guest_wasm_run",
        json!({ "fuel": fuel - 1 }),
    );
    assert_eq!(starved["trap"], "OutOfFuel");
    assert_eq!(starved["fuel_consumed"], fuel - 1);
    assert_eq!(starved["fuel_remaining"], 0);
    assert_eq!(starved["results"], json!([]));
    let spin = parity(
        &mut mcp,
        &dir.0,
        "guest_wasm_run",
        json!({ "export": "spin", "fuel": 5000 }),
    );
    assert_eq!(spin["trap"], "OutOfFuel");
    assert_eq!(spin["fuel_consumed"], 5000);

    // A caller-supplied module: mul(a, b) -> a * b.
    use strata_guest::{op, Code, ValType, WasmBuilder};
    let mut b = WasmBuilder::new();
    let mut body = Code::new();
    body.local_get(0).local_get(1).op(op::I32_MUL);
    let f = b.func(&[ValType::I32, ValType::I32], &[ValType::I32], &[], &body);
    b.export_func("mul", f);
    let hex: String = b.build().iter().map(|x| format!("{x:02x}")).collect();
    let mul = parity(
        &mut mcp,
        &dir.0,
        "guest_wasm_run",
        json!({ "wasm_hex": hex, "export": "mul", "args": [6, 7] }),
    );
    assert_eq!(mul["results"], json!([42]));
    assert_eq!(mul["fuel_consumed"], 4);
    let (text, is_error) = mcp.call_raw("guest_wasm_run", &json!({ "wasm_hex": "00ff" }));
    assert!(is_error, "{text}");
}

fn write_project(root: &Path) {
    fs::create_dir_all(root.join("scenes")).unwrap();
    fs::write(
        root.join("strata.project.json"),
        json!({ "strata_project": 1, "name": "gaps", "startup_scene": "main", "tick_hz": 60, "actions": ["use"] })
            .to_string(),
    )
    .unwrap();
    let scene = json!({
        "version": 1,
        "name": "main",
        "seed": 5,
        "actions": ["use"],
        "behaviors": {
            "guide_mind": {
                "vars": { "goal": 0, "visits": 0 },
                "rules": [
                    { "id": "goal", "on": { "on_external_event": { "channel": "patrol_point" } },
                      "do": [ { "set_var": { "var": "goal", "from_payload": true } } ] },
                    { "id": "visit", "on": { "on_external_event": { "channel": "interact_station" } },
                      "do": [ { "add_var": { "var": "visits", "from_payload": true } } ] }
                ]
            }
        },
        "entities": {
            "guide": {
                "tags": ["role.crew.lead"],
                "components": { "transform": { "pos": [0.0, 0.0, 0.0] }, "behavior": "guide_mind" }
            },
            "station": {
                "tags": ["station.repair"],
                "components": {
                    "transform": { "pos": [2.0, 0.0, 0.0] },
                    "smart_object": { "slots": [
                        { "slot_id": "front", "activity_tag": "interact.station.repair",
                          "entry_offset_mm": [0, 0, 800], "claim_radius_mm": 1500, "active_ticks": 30,
                          "required_tag_prefix": "role.crew", "blocked_tag_prefix": "status.immobilized" },
                        { "slot_id": "side", "activity_tag": "interact.station.inspect",
                          "entry_offset_mm": [800, 0, 0], "claim_radius_mm": 1000 }
                    ] }
                }
            },
            "patrol_a": { "tags": ["patrol.route.a"], "components": { "transform": { "pos": [0.0, 0.0, 3.0] } } },
            "patrol_b": { "tags": ["patrol.route.b"], "components": { "transform": { "pos": [-3.0, 0.0, 0.0] } } },
            "frozen": { "tags": ["status.immobilized.frozen"], "components": { "transform": { "pos": [40.0, 0.0, 0.0] } } }
        }
    });
    fs::write(root.join("scenes/main.scene.json"), scene.to_string()).unwrap();
}

fn keys(table: &Value) -> Vec<String> {
    table["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn mind_commits_replay_safe_events_and_queries_see_smart_slots_and_tags() {
    let dir = TempDir::new();
    write_project(&dir.0);
    let mut mcp = Mcp::start(&dir.0);
    mcp.call("project_init", json!({}));
    mcp.call("play_step", json!({ "ticks": 1 }));

    // Smart-object slots and hierarchical tag filters in the core query.
    let slots = mcp.call("play_query", json!({ "select": "smart_slots" }));
    assert_eq!(slots["cols"][2], "slot_id");
    let rows = slots["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][2], "front");
    assert_eq!(rows[0][3], "interact.station.repair");
    assert_eq!(rows[0][4], json!([2000, 0, 800]));
    let q = |mcp: &mut Mcp, prefix: &str| {
        keys(&mcp.call(
            "play_query",
            json!({ "select": "entities", "tag_prefix": prefix }),
        ))
    };
    assert_eq!(q(&mut mcp, "patrol"), ["patrol_a", "patrol_b"]);
    assert_eq!(q(&mut mcp, "patrol.route.b"), ["patrol_b"]);
    assert!(
        q(&mut mcp, "patrol.rou").is_empty(),
        "segments, not characters"
    );
    assert_eq!(q(&mut mcp, "role.crew"), ["guide"]);
    assert_eq!(q(&mut mcp, "status.immobilized"), ["frozen"]);
    let station = mcp.call(
        "play_query",
        json!({ "select": "smart_slots", "tag_prefix": "station", "limit": 1 }),
    );
    assert_eq!(
        (station["total"].clone(), keys(&station)),
        (json!(2), vec!["station".to_string()])
    );
    let (text, is_error) = mcp.call_raw(
        "play_query",
        &json!({ "select": "fates", "tag_prefix": "role" }),
    );
    assert!(is_error, "{text}");

    // A valid model proposal becomes a recorded external event.
    let actions = json!(["patrol_point", "interact_station"]);
    let fallback = json!({ "rules": [
        { "action": "interact_station", "target_tag": "station.repair", "value_i64": 3,
          "factors": [ { "constant": { "score": 10 } } ] }
    ]});
    let model = mcp.call(
        "mind_step",
        json!({
            "agent": "guide",
            "actions": actions,
            "fallback": fallback,
            "proposal": { "request_id": 1, "action": "patrol_point", "target": "patrol_a",
                          "value_i64": 42, "utterance": "Heading out." }
        }),
    );
    assert_eq!(model["decision"]["source"], "model");
    assert_eq!(model["rejected"], Value::Null);
    assert_eq!(model["event"]["channel"], "patrol_point");
    assert_eq!(model["event"]["target"], "guide");
    assert!(model["perception"]["nearby"]
        .as_array()
        .unwrap()
        .contains(&json!("patrol_a")));
    assert!(
        !model["perception"]["nearby"]
            .as_array()
            .unwrap()
            .contains(&json!("frozen")),
        "outside the radius"
    );
    assert_eq!(model["replay_ok"], true);
    let vars = mcp.call("play_query", json!({ "select": "vars", "ids": ["guide"] }));
    assert!(vars["rows"]
        .as_array()
        .unwrap()
        .contains(&json!(["guide", "goal", 42])));
    // The step stamp and the reported state hash agree.
    assert_eq!(model["s"][2], model["state_hash"]);

    // A hallucinated target is rejected and the utility fallback answers.
    let fell = mcp.call(
        "mind_step",
        json!({
            "agent": "guide",
            "actions": actions,
            "fallback": fallback,
            "proposal": "{\"request_id\":2,\"action\":\"patrol_point\",\"target\":\"nowhere\"}"
        }),
    );
    assert_eq!(fell["rejected"], "UnknownTarget");
    assert_eq!(fell["decision"]["source"], "fallback");
    assert_eq!(fell["decision"]["target"], "station");
    assert_eq!(fell["event"]["payload_i64"], 3);
    let vars = mcp.call("play_query", json!({ "select": "vars", "ids": ["guide"] }));
    assert!(vars["rows"]
        .as_array()
        .unwrap()
        .contains(&json!(["guide", "visits", 3])));

    // No proposal at all: fallback only. Replay re-simulates the whole tape,
    // including the recorded decisions, to the same hashes.
    let third = mcp.call(
        "mind_step",
        json!({ "agent": "guide", "actions": actions, "fallback": fallback }),
    );
    assert_eq!(third["decision"]["source"], "fallback");
    let replay = mcp.call("replay_verify", json!({}));
    assert_eq!(replay["ok"], true, "{replay}");
    assert_eq!(replay["ticks"], 4);
    assert_eq!(replay["first_mismatch"], Value::Null);
    let live = mcp.call("net_snapshot_delta", json!({ "live": true }));
    assert_eq!(live["hash_match"], true);
    assert_eq!(live["target_hash"], third["state_hash"]);

    let (text, is_error) = mcp.call_raw(
        "mind_step",
        &json!({ "agent": "ghost", "actions": actions }),
    );
    assert!(is_error && text.contains("unknown_entity"), "{text}");
}

#[test]
fn an_agent_can_learn_fix_and_film_an_effect_from_tool_output_alone() {
    let dir = TempDir::new();
    let mut mcp = Mcp::start(&dir.0);

    let overview = parity(&mut mcp, &dir.0, "vfx_schema", json!({}));
    let particles = parity(
        &mut mcp,
        &dir.0,
        "vfx_schema",
        json!({ "layer": "particles" }),
    );
    assert!(overview["layer_types"].to_string().contains("particles"));
    let mut layer = particles["example"].clone();
    let mut recipe = json!({ "layers": [layer.clone()] });
    let good = parity(&mut mcp, &dir.0, "vfx_check", json!({ "recipe": recipe }));
    assert_eq!(good["ok"], true, "{good}");

    layer["sprite"] = json!("dirt");
    recipe["layers"] = json!([layer]);
    let bad = parity(&mut mcp, &dir.0, "vfx_check", json!({ "recipe": recipe }));
    assert_eq!(bad["ok"], false);
    let problem = bad["problems"].to_string();
    assert!(
        problem.contains("sprite") && problem.contains("dust"),
        "{bad}"
    );

    recipe["layers"] = json!([particles["example"]]);
    let shot = mcp.call(
        "vfx_render",
        json!({ "recipe": recipe, "sheet": "sheet.png", "times": [0.1, 0.4] }),
    );
    assert_eq!(shot["sheet"], "sheet.png");
    assert!(shot["peak"]["particles"].as_u64().unwrap() > 0, "{shot}");
    let png = std::fs::read(dir.0.join("sheet.png")).unwrap();
    assert_eq!(&png[1..4], b"PNG");
}
