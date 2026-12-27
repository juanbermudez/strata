extern crate alloc;

#[path = "../src/cook/mod.rs"]
pub mod cook;
#[path = "../src/dcc/mod.rs"]
pub mod dcc;
#[path = "../src/mcp/mod.rs"]
pub mod mcp;
#[path = "../src/qa_gate.rs"]
pub mod qa_gate;
#[path = "../src/relay_bench.rs"]
pub mod relay_bench;
#[path = "../src/stage.rs"]
pub mod stage;
#[path = "../src/vfx.rs"]
pub mod vfx;
#[path = "../src/vfx_stage.rs"]
pub mod vfx_stage;

pub use strata_observe::critic;
#[path = "../../strata-observe/src/swarm.rs"]
mod reference;

use bytemuck::Zeroable;
use mcp::{Session, Toolset, MAX_RESPONSE};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};
use strata_observe::{play, DiagCode, PlayScenario};
use strata_world::{SceneDoc, TickInputs};

struct Project(PathBuf);

impl Project {
    fn new() -> (Self, Session) {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "strata-assets-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let mut s = Session::new(dir.clone());
        ok(&mut s, "project_init", json!({}));
        fs::write(
            dir.join("strata.assets.json"),
            r#"{"schema":"strata.assets.v2","assets":[]}"#,
        )
        .unwrap();
        (Self(dir), s)
    }

    fn rpc(&self, flags: &[&str], mode: &str, calls: &[(&str, Value)]) -> Vec<(bool, Value)> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_strata"))
            .args(["mcp", "--project"])
            .arg(&self.0)
            .args(flags)
            .env("MCP_READ_ONLY_MODE", mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for (id, (name, args)) in calls.iter().enumerate() {
            let request = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
            writeln!(input, "{request}").unwrap();
        }
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let replies: Vec<_> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|msg| msg["method"] != "notifications/tools/list_changed")
            .enumerate()
            .map(|(i, msg)| {
                assert_eq!(msg["id"], i);
                let r = &msg["result"];
                (
                    r["isError"].as_bool().unwrap(),
                    serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap(),
                )
            })
            .collect();
        assert_eq!(replies.len(), calls.len());
        replies
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn call(s: &mut Session, name: &str, args: Value, error: bool) -> Value {
    let out = s.call(name, &args).unwrap();
    assert_eq!(out.is_error, error, "{name}: {}", out.text);
    assert!(out.text.len() <= MAX_RESPONSE);
    serde_json::from_str(&out.text).unwrap()
}

fn ok(s: &mut Session, name: &str, args: Value) -> Value {
    call(s, name, args, false)
}

#[test]
fn tools_list_default_under_7200_bytes() {
    let mut s = Session::new(".".into());
    let reply = &mcp::handle_line(&mut s, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)[0];
    let names: Vec<_> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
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
            "tools_enable"
        ]
    );
    let bytes = reply.to_string().len();
    println!(
        "tools/list {bytes} B, result {} B",
        reply["result"].to_string().len()
    );
    assert!(bytes <= 7200);
}

#[test]
fn u16_toolsets_load_independently() {
    let mut s = Session::new(".".into());
    assert_eq!(Toolset::Core.bit(), 0);
    assert_eq!(
        Toolset::OPTIONAL.map(Toolset::bit),
        [1u16, 2, 4, 8, 16, 32, 64, 128, 256]
    );
    for (set, expected) in [
        (
            Toolset::Asset,
            vec![
                "asset_inspect",
                "asset_import",
                "asset_cook",
                "asset_lookdev",
                "asset_qa_gate",
                "asset_job_status",
            ],
        ),
        (Toolset::Dcc, vec!["dcc_discover", "dcc_run_recipe"]),
    ] {
        assert!(!s.is_enabled(set));
        ok(&mut s, "tools_enable", json!({"toolsets":[set.name()]}));
        assert_eq!(
            s.listed_tools()
                .filter(|t| t.toolset == set)
                .map(|t| t.name)
                .collect::<Vec<_>>(),
            expected
        );
    }
    assert_eq!(s.enabled, 384);
    let writes: Vec<_> = mcp::TOOLS
        .iter()
        .filter(|t| !t.read_only)
        .map(|t| t.name)
        .collect();
    assert_eq!(
        writes,
        [
            "project_init",
            "scene_patch",
            "scene_revert",
            "behavior_write",
            "play_step",
            "vfx_render",
            "mind_step",
            "asset_import",
            "asset_cook",
            "asset_lookdev",
            "asset_qa_gate",
            "dcc_run_recipe"
        ]
    );
}

#[test]
fn dcc_permission_is_independent_of_lazy_enablement() {
    let (dir, mut s) = Project::new();
    let args = json!({"recipe":"preview","args":"request.json"});
    for _ in 0..2 {
        let denied = call(&mut s, "dcc.run_recipe", args.clone(), true);
        assert_eq!(denied["error"], "dcc_not_allowed");
        assert_eq!(denied["code"], DiagCode::DCC_NOT_ALLOWED.id());
        assert!(s.is_enabled(Toolset::Dcc));
    }
    s.allow_dcc = true;
    let permitted = ok(&mut s, "dcc_run_recipe", args.clone());
    assert_eq!(permitted["status"], "failed");
    assert!(permitted["code"].is_string());
    assert_eq!(
        ok(
            &mut s,
            "asset_job_status",
            json!({"job_id":permitted["job_id"]})
        ),
        permitted
    );
    s.allow_dcc = false;
    let path = dir.0.join(mcp::session::MANIFEST);
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["mcp"] = json!({"allow_dcc":true});
    fs::write(&path, manifest.to_string()).unwrap();
    assert_eq!(ok(&mut s, "dcc_run_recipe", args.clone()), permitted);
    manifest["mcp"] = json!({"allow_dcc":false});
    fs::write(&path, manifest.to_string()).unwrap();
    assert_eq!(
        call(&mut s, "dcc_run_recipe", args, true)["error"],
        "dcc_not_allowed"
    );
    assert_eq!(
        dir.rpc(&["--allow-dcc"], "", &[("dcc_discover", json!({}))])[0].1["allow_dcc"],
        true
    );
}

#[test]
fn deterministic_job_ids_receipts_and_failures() {
    let (dir, mut s) = Project::new();
    let args = json!({"target":"all","profile":"dev","build_key":"v1"});
    let cook = ok(&mut s, "asset_cook", args.clone());
    assert_eq!(cook["status"], "done", "{cook}");
    let expected = format!("{:x}", Sha256::digest(format!("asset_cook\0{args}\0v1")));
    assert_eq!(cook["job_id"], expected);
    assert_eq!(
        ok(
            &mut s,
            "asset_cook",
            json!({"build_key":"v1","profile":"dev","target":"all"})
        ),
        cook
    );
    assert_eq!(
        ok(&mut s, "asset_job_status", json!({"job_id":expected})),
        cook
    );
    let lock = ok(
        &mut s,
        "asset_inspect",
        json!({"path":cook::lock::CANDIDATE}),
    );
    assert_eq!(lock["document"]["generation"], 1);
    assert_eq!(
        ok(&mut s, "asset_cook", json!({"verify_lock":true}))["status"],
        "done"
    );
    let qa = ok(&mut s, "asset_qa_gate", json!({"verdict":"result.json"}));
    assert_eq!(qa["status"], "failed");
    assert_eq!(
        ok(&mut s, "asset_job_status", json!({"job_id":qa["job_id"]})),
        qa
    );
    fs::write(dir.0.join("input.gltf"), r#"{"asset":{"version":"2.0"}}"#).unwrap();
    let replies = dir.rpc(
        &[],
        "",
        &[
            ("asset_import", json!({"path":"input.gltf"})),
            ("asset_import", json!({"path":"input.gltf"})),
            (
                "asset_lookdev",
                json!({"out":"sheet.png","gate_strict":true}),
            ),
        ],
    );
    assert_eq!(replies[0].1["status"], "done", "{replies:?}");
    assert_eq!(replies[0], replies[1]);
    assert_eq!(replies[2].1["status"], "failed");
}

#[test]
fn guarded_paths_and_str2_inspection() {
    use strata_asset::*;
    let (dir, mut s) = Project::new();
    s.allow_dcc = true;
    for (name, args) in [
        ("asset_inspect", json!({"path":"../other"})),
        ("asset_import", json!({"path":"/other"})),
        ("asset_cook", json!({"rights_policy":"../other"})),
        ("asset_lookdev", json!({"out":"../other.png"})),
        ("asset_qa_gate", json!({"verdict":"../other"})),
        (
            "dcc_run_recipe",
            json!({"recipe":"preview","args":"../other"}),
        ),
    ] {
        assert_eq!(
            call(&mut s, name, args, true)["error"],
            "path_escapes_project"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("..", dir.0.join("link")).unwrap();
        assert_eq!(
            call(&mut s, "asset_inspect", json!({"path":"link/other"}), true)["error"],
            "path_escapes_project"
        );
    }
    let mesh = Str2Mesh {
        kind: STR2_KIND_RIGID_MESH,
        vertices: vec![Vertex44B::zeroed(); 3],
        indices: vec![0, 1, 2],
        lods: vec![LodRange48B {
            vertex_count: 3,
            index_count: 3,
            ..LodRange48B::zeroed()
        }],
        submeshes: vec![Submesh16B {
            index_count: 3,
            ..Submesh16B::zeroed()
        }],
        materials: vec![MaterialRef48B::zeroed()],
        ..Default::default()
    };
    fs::write(
        dir.0.join("test.str2"),
        Str2Writer::encode_mesh(&mesh).unwrap(),
    )
    .unwrap();
    let v = ok(&mut s, "asset_inspect", json!({"path":"test.str2"}));
    assert_eq!(v["header"]["magic"], "STR2");
    assert_eq!(
        v["header"]["section_count"],
        v["sections"].as_array().unwrap().len()
    );
    assert_eq!(v["rig"]["joints"], 0);
}

#[test]
fn read_only_flag_and_environment_reject_writes_before_dispatch() {
    let (dir, mut s) = Project::new();
    let scenario = json!({"max_ticks":2,"goals":[]});
    let requests = [
        ("scene.patch", json!({})),
        ("play_step", json!({})),
        ("asset_cook", json!({})),
        ("dcc_run_recipe", json!({})),
        ("critic_play", json!({"scenario":scenario,"save":"attempt"})),
        ("scene_read", json!({})),
        ("critic_check", json!({})),
        ("critic_play", json!({"scenario":scenario,"save":null})),
        ("asset_inspect", json!({})),
        ("dcc_discover", json!({})),
        ("replay_verify", json!({})),
    ];
    let journal = dir.0.join(".strata/journal/main.json");
    let before = fs::read(&journal).unwrap();
    let path = dir.0.join("scenes/main.scene.json");
    let mut scene: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    scene["entities"]["sample"] = json!({"components":{}});
    fs::write(&path, scene.to_string()).unwrap();
    for (flags, mode) in [
        (vec!["--read-only", "--allow-dcc"], ""),
        (vec![], "1"),
        (vec![], "TRUE"),
        (vec![], "YeS"),
    ] {
        let replies = dir.rpc(&flags, mode, &requests);
        for (error, body) in &replies[..5] {
            assert!(*error);
            assert_eq!(body["error"], "read_only_mode");
        }
        for (error, body) in &replies[5..10] {
            assert!(!*error, "{body}");
        }
        assert_eq!(replies[10].1["error"], "no_play_session");
    }
    assert_eq!(before, fs::read(&journal).unwrap());
    assert!(!dir.0.join("plays/attempt.play.json").exists());
    ok(&mut s, "play_step", json!({}));
    s.read_only = true;
    assert_eq!(ok(&mut s, "replay_verify", json!({}))["ok"], true);
    for (tool, flag, field, expected) in [
        ("play_step", "--read-only", "error", json!("read_only_mode")),
        ("dcc_discover", "--allow-dcc", "allow_dcc", json!(true)),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_strata"))
            .args(["tool", tool, flag, "--project"])
            .arg(&dir.0)
            .output()
            .unwrap();
        let body: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body[field], expected);
    }
}

#[test]
fn small_responses_are_byte_identical() {
    let (_dir, mut s) = Project::new();
    let mut scene = SceneDoc::new("main");
    scene.actions = mcp::session::DEFAULT_ACTIONS.map(String::from).to_vec();
    let summary = json!({"actions":scene.actions,"behaviors":[],"digest":format!("{:016x}",scene.digest()),"entities":[],"rev":0,"scene":"main"});
    assert_eq!(
        s.call("scene_read", &json!({"summary":true})).unwrap().text,
        summary.to_string()
    );
    let explain = r#"{"fix":"Edit with a `set_component` patch using this schema.","id":"component:behavior","kind":"component","schema":"\"behavior name\"","severity":null,"summary":"Name of a behavior in `behaviors`.","title":"behavior"}"#;
    assert_eq!(
        s.call("explain_code", &json!({"code":"component:behavior"}))
            .unwrap()
            .text,
        explain
    );
    ok(&mut s, "play_step", json!({"ticks":125}));
    for args in [json!({}), json!({"rows":0}), json!({"rows":5})] {
        assert_eq!(
            s.call("replay_verify", &args).unwrap().text,
            r#"{"first_mismatch":null,"ok":true,"segments":3,"ticks":125}"#
        );
    }
}

#[test]
fn whole_rows_page_at_the_byte_limit() {
    let mut s = Session::new(".".into());
    let rows: Vec<_> = (0..2400)
        .map(|n| json!([n,n,"sample",true,"unhandled",null,{"label":"δ\\\"".repeat(10)}]))
        .collect();
    s.critic_fates = rows.clone();
    let mut after = 0;
    while after < rows.len() {
        let mut page = ok(
            &mut s,
            "play_fates",
            json!({"limit":rows.len(),"after":after}),
        );
        let got = page["rows"].as_array().unwrap();
        assert!(!got.is_empty());
        assert_eq!(page["total"], rows.len());
        assert_eq!(page["after"], after);
        assert_eq!(got, &rows[after..after + got.len()]);
        after += got.len();
        assert_eq!(page["remaining"], rows.len() - after);
        if after < rows.len() {
            page["rows"]
                .as_array_mut()
                .unwrap()
                .push(rows[after].clone());
            page["remaining"] = json!(rows.len() - after - 1);
            assert!(page.to_string().len() > MAX_RESPONSE);
        }
    }
    let empty = ok(
        &mut s,
        "play_fates",
        json!({"limit":rows.len(),"after":after+1}),
    );
    assert_eq!(empty["after"], after + 1);
    assert_eq!(empty["remaining"], 0);
    assert_eq!(empty["rows"], json!([]));
    let (dir, mut s) = Project::new();
    fs::write(
        dir.0.join("strata.assets.json"),
        json!({"name":"x".repeat(65536)}).to_string(),
    )
    .unwrap();
    let error = call(&mut s, "asset_inspect", json!({}), true);
    assert_eq!(error["error"], "response_too_large");
}

#[test]
fn divergent_tape_matches_serial_and_reports_expected_then_actual() {
    let (_dir, mut s) = Project::new();
    ok(&mut s, "play_step", json!({"ticks":126}));
    let p = s.play.as_mut().unwrap();
    *p.tape.frame_mut(64).unwrap() = TickInputs::new().press(0);
    p.tape.finish(&p.world);
    let serial = p.tape.verify();
    assert_eq!(reference::verify_tape_parallel(&p.tape, 4), serial);
    let m = serial.first_mismatch.unwrap();
    assert_eq!(m.tick, 65);
    assert!(!m.divergences.is_empty());
    let legacy = json!({"ok":false,"ticks":126,"segments":3,"first_mismatch":{"tick":m.tick,"expected":format!("{:016x}",m.expected),"actual":format!("{:016x}",m.actual),"divergences":m.divergences.len()}});
    for args in [json!({}), json!({"rows":0})] {
        assert_eq!(
            s.call("replay_verify", &args).unwrap().text,
            legacy.to_string()
        );
    }
    let report = ok(&mut s, "replay_verify", json!({"rows":1}));
    assert_eq!(report["first_mismatch"], legacy["first_mismatch"]);
    assert_eq!(
        report["cols"],
        json!(["entity", "field", "expected", "actual"])
    );
    assert_eq!(
        report["rows"],
        json!([[null, "world.next_input_seq", "0", "1"]])
    );
}

#[test]
fn seeded_play_matches_serial_and_snapshot_branches_leave_play_untouched() {
    let (_dir, mut s) = Project::new();
    let scenario = json!({"max_ticks":5,"goals":[]});
    let seeds = [41, 7, 19, 7, 1];
    let args = json!({"scenario":scenario,"from_tick":3});
    assert_eq!(
        call(&mut s, "critic_play", args.clone(), true)["error"],
        "no_play_session"
    );
    ok(
        &mut s,
        "play_step",
        json!({"ticks":74,"inputs":[{"tick":1,"press":["jump"]}]}),
    );
    let p = s.play.as_ref().unwrap();
    let live = p.world.stamp();
    let doc = p.world.doc().clone();
    let snap = p.tape.seek(3).unwrap().snapshot();
    let jobs: Vec<_> = seeds
        .iter()
        .map(|&seed| {
            let mut scenario: PlayScenario = serde_json::from_value(scenario.clone()).unwrap();
            scenario.seed = Some(seed);
            reference::SwarmJob::scene(doc.clone(), scenario)
        })
        .collect();
    let expected: Vec<_> = seeds
        .iter()
        .zip(reference::run_swarm_scenarios(&jobs, 3))
        .zip(&jobs)
        .map(|((seed, v), job)| {
            assert_eq!(v.to_json(), play(&doc, &job.scenario).to_json());
            json!({"seed":seed,"pass":v.pass,"ticks":v.final_tick,"blame":v.blame})
        })
        .collect();
    assert_eq!(
        ok(
            &mut s,
            "critic_play",
            json!({"scenario":scenario,"seeds":seeds})
        )["runs"],
        json!(expected)
    );
    let branch = ok(&mut s, "critic_play", args);
    let serial = critic::play_world(
        snap.to_world(),
        &serde_json::from_value(scenario.clone()).unwrap(),
    );
    assert_eq!(branch["s"], serial.to_json()["s"]);
    assert_eq!(branch["ticks"], 8);
    assert_eq!(
        ok(
            &mut s,
            "critic_play",
            json!({"scenario":scenario,"from_tick":74})
        )["ticks"],
        79
    );
    let batch = ok(
        &mut s,
        "critic_play",
        json!({"scenario":scenario,"from_tick":3,"seeds":seeds}),
    );
    for (i, mut job) in jobs.into_iter().enumerate() {
        job.start = reference::SwarmStart::Snapshot(Box::new(snap.clone()));
        let v = job.run();
        assert_eq!(
            batch["runs"][i],
            json!({"seed":seeds[i],"pass":v.pass,"ticks":v.final_tick,"blame":v.blame})
        );
    }
    assert_eq!(
        call(
            &mut s,
            "critic_play",
            json!({"scenario":scenario,"from_tick":75}),
            true
        )["error"],
        "invalid_arguments"
    );
    assert_eq!(s.play.unwrap().world.stamp(), live);
}
