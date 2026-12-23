use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Project {
    root: PathBuf,
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "strata-change-prove-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let mut process = Command::new(env!("CARGO_BIN_EXE_strata"))
            .args(["mcp", "--project"])
            .arg(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let mut project = Self {
            root,
            process,
            input,
            output,
            id: 0,
        };
        project.call("project_init", json!({"actions": ["activate"]}));
        project.call("scene_patch", json!({"ops": [
            behavior(1),
            {"op": "add_entity", "id": "counter", "record": {"components": {"behavior": "counter"}}},
            {"op": "add_entity", "id": "marker", "record": {"components": {"vars": {"value": 0}}}},
            {"op": "add_entity", "id": "panel", "record": {"components": {
                "ui": {"node_id": "panel", "rect_px": [0, 0, 40, 40], "visible": false, "captures": ["activate"]}
            }}}
        ]}));
        project
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.id += 1;
        writeln!(
            self.input,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": self.id, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            })
        )
        .unwrap();
        self.input.flush().unwrap();
        loop {
            let mut line = String::new();
            assert!(self.output.read_line(&mut line).unwrap() > 0, "{name}");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["method"] == "notifications/tools/list_changed" {
                continue;
            }
            assert_eq!(reply["id"], self.id);
            let result = &reply["result"];
            assert_eq!(result["isError"], false, "{name}: {reply}");
            return serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn behavior(delta: i64) -> Value {
    json!({
        "op": "define_behavior", "name": "counter", "def": {
            "vars": {"value": 0},
            "rules": [{
                "id": "increment", "on": {"on_action": {"action": "activate"}},
                "do": [{"add_var": {"var": "value", "delta": delta}}]
            }]
        }
    })
}

fn marker(value: i64) -> Value {
    json!({"op": "set_component", "id": "marker", "component": "vars", "value": {"value": value}})
}

#[test]
fn isolated_patch_shares_pages_and_preserves_disk_and_live_play() {
    let mut project = Project::new();
    project.call("play_step", json!({"ticks": 2}));
    let before = project.call("play_step", json!({"ticks": 0, "select": "vars"}));
    let tape_before = project.call("replay_verify", json!({}));
    let scene = project.root.join("scenes/main.scene.json");
    let journal = project.root.join(".strata/journal/main.json");
    let scene_before = fs::read(&scene).unwrap();
    let journal_before = fs::read(&journal).unwrap();
    fs::write(
        project.root.join("plays/check.play.json"),
        br#"{"max_ticks": 5}"#,
    )
    .unwrap();

    let verdict = project.call(
        "change_prove",
        json!({
            "scene": "main", "expect_rev": 1, "ops": [marker(3)], "allow": ["marker.vars.value"],
            "scenario": {"max_ticks": 5},
            "expect_end": [{"entity": "marker", "var": "value", "before": 0, "after": 3}]
        }),
    );
    assert_eq!(verdict["status"], "pass", "{verdict}");
    assert_eq!(verdict["ticks_compared"], 5);
    assert_eq!(verdict["unused_allowances"], json!([]));
    assert!(verdict["shared_pages_initial"].as_u64().unwrap() > 0);
    assert_eq!(fs::read(&scene).unwrap(), scene_before);
    assert_eq!(fs::read(&journal).unwrap(), journal_before);
    assert_eq!(
        project.call("play_step", json!({"ticks": 0, "select": "vars"})),
        before
    );
    assert_eq!(project.call("replay_verify", json!({})), tape_before);
    assert_eq!(project.call("play_step", json!({"ticks": 1}))["edits"], 0);
}

#[test]
fn first_undeclared_variable_diff_reports_exact_writer() {
    let mut project = Project::new();
    let verdict = project.call(
        "change_prove",
        json!({
            "ops": [behavior(2)],
            "scenario": {"max_ticks": 10, "inputs": [{"tick": 2, "press": ["activate"]}]},
            "allow": ["counter.vars.value@3"]
        }),
    );
    assert_eq!(verdict["status"], "unexpected", "{verdict}");
    assert_eq!(verdict["ticks_compared"], 3);
    assert_eq!(verdict["parted_at"], 2);
    assert_eq!(verdict["unused_allowances"].as_array().unwrap().len(), 1);
    let d = &verdict["unexpected"][0];
    assert_eq!(d["field"], "value");
    assert_eq!(
        d["right_writer"],
        json!({
            "kind": "behavior_rule", "behavior": "counter", "rule": 0, "pc": 0,
            "cause": {"kind": "input", "seq": 0}
        })
    );
}

#[test]
fn first_undeclared_input_fate_diff_reports_both_terminal_routes() {
    let mut project = Project::new();
    let verdict = project.call("change_prove", json!({
        "ops": [{"op": "set_component", "id": "panel", "component": "ui", "merge": true, "value": {"visible": true}}],
        "allow": ["panel.ui.visible", "counter.vars", "counter.behavior_runtime"],
        "scenario": {"max_ticks": 5, "inputs": [{"tick": 1, "press": ["activate"]}]}
    }));
    assert_eq!(verdict["status"], "unexpected", "{verdict}");
    assert_eq!(verdict["parted_at"], 1);
    let diffs = verdict["unexpected"].as_array().unwrap();
    assert_eq!(diffs.len(), 1, "{verdict}");
    assert_eq!(diffs[0]["component"], "input_fate");
    assert_eq!(diffs[0]["left_writer"]["fate"], "consumed_by_gameplay");
    assert_eq!(diffs[0]["right_writer"]["fate"], "consumed_by_ui");
}

#[test]
fn alias_object_allowance_unused_warning_unmet_and_stale() {
    let mut project = Project::new();
    let verdict = project.call(
        "change_prove",
        json!({
            "ops": [marker(5)], "allow": ["transform"],
            "says": [{"key": "marker", "component": "vars", "field": "value"}],
            "expect_end": [{"entity": "marker", "var": "value", "after": 4}], "scenario": {"max_ticks": 2}
        }),
    );
    assert_eq!(verdict["status"], "unmet", "{verdict}");
    assert_eq!(verdict["ticks_compared"], 2);
    assert_eq!(verdict["unused_allowances"].as_array().unwrap().len(), 1);
    assert_eq!(verdict["unused_allowances"][0]["component"], "transform");
    assert_eq!(verdict["unmet_assertions"][0]["after"], 4);
    let stale = project.call("change_prove", json!({"expect_rev": 0, "ops": [marker(5)]}));
    assert_eq!(stale["status"], "stale");
    assert_eq!(stale["ticks_compared"], 0);
    assert_eq!(stale["base_rev"], 1);
}

#[test]
fn external_edit_is_read_as_a_temporary_revision() {
    let mut project = Project::new();
    project.call("play_step", json!({"ticks": 1}));
    let scene = project.root.join("scenes/main.scene.json");
    let journal = project.root.join(".strata/journal/main.json");
    let journal_before = fs::read(&journal).unwrap();
    let mut edited: Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    edited["entities"]["marker"]["components"]["vars"]["value"] = json!(7);
    let disk = serde_json::to_vec(&edited).unwrap();
    fs::write(&scene, &disk).unwrap();

    let verdict = project.call(
        "change_prove",
        json!({
            "expect_rev": 2, "ops": [], "scenario": {"max_ticks": 1},
            "expect_end": [{"entity": "marker", "var": "value", "before": 7, "after": 7}]
        }),
    );
    assert_eq!(verdict["status"], "pass", "{verdict}");
    assert_eq!(fs::read(&scene).unwrap(), disk);
    assert_eq!(fs::read(&journal).unwrap(), journal_before);
    assert_eq!(project.call("play_step", json!({"ticks": 1}))["edits"], 0);
}

#[test]
fn runtime_fault_reports_the_failing_opcode() {
    let mut project = Project::new();
    let mut patch = behavior(1);
    patch["def"]["rules"][0]["do"] = json!([{"character_jump": {}}]);
    let verdict = project.call(
        "change_prove",
        json!({
            "ops": [patch],
            "allow": ["counter.vars"],
            "scenario": {"max_ticks": 10, "inputs": [{"tick": 1, "press": ["activate"]}]},
            "limit": 1
        }),
    );
    assert_eq!(verdict["status"], "unexpected", "{verdict}");
    assert_eq!(verdict["parted_at"], 1);
    assert_eq!(verdict["unexpected_total"], 1);
    let fault = &verdict["unexpected"][0];
    assert_eq!(fault["component"], "run_fault");
    assert_eq!(fault["field"], "character_missing");
    assert_eq!(fault["right_writer"]["kind"], "behavior_rule");
    assert_eq!(fault["right_writer"]["pc"], 0);
}
