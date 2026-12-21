use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

fn calls(requests: &[(&str, Value)]) -> Vec<Value> {
    let project = std::env::temp_dir().join(format!(
        "strata-ui-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&project).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args(["mcp", "--project"])
        .arg(&project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for (id, (name, args)) in requests.iter().enumerate() {
        let msg = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(input, "{msg}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    fs::remove_dir_all(project).unwrap();
    assert!(output.status.success());
    let responses: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|v| v.get("id").is_some())
        .map(|v| v["result"].clone())
        .collect();
    assert_eq!(responses.len(), requests.len());
    responses
}

fn body(reply: &Value) -> Value {
    serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn missing_play_and_unknown_view_report_tool_errors() {
    let replies = calls(&[
        ("ui_tree", json!({"view":"resolved"})),
        ("ui_tree", json!({"view":"other"})),
    ]);
    for (reply, error) in replies.iter().zip(["no_play", "invalid_arguments"]) {
        assert_eq!(reply["isError"], true);
        assert_eq!(body(reply)["error"], error);
    }
}

#[test]
fn resolved_uses_live_geometry_and_report_order_without_admitting_pending_edits() {
    let read = ("ui_tree", json!({"view":"resolved"}));
    let replies = calls(&[
        ("project_init", json!({})),
        (
            "scene_patch",
            json!({"ops":[
                {"op":"add_entity","id":"sheet","record":{"components":{"ui":{"node_id":"panel","rect_px":[0,0,300,200],"z_layer":4,"modal":true}}}},
                {"op":"add_entity","id":"confirm","record":{"components":{"ui":{"node_id":"button","rect_px":[30,40,12,16],"z_layer":5,"captures":["ui_accept"]}}}}
            ]}),
        ),
        ("ui_tree", json!({})),
        ("ui_tree", json!({"view":"authored"})),
        (
            "play_step",
            json!({"ticks":2,"inputs":[{"tick":0,"press":["ui_cancel"]},{"tick":1,"press":["ui_cancel","ui_accept"]}]}),
        ),
        read.clone(),
        (
            "scene_patch",
            json!({"ops":[{"op":"set_component","id":"confirm","component":"ui","value":{"visible":false},"merge":true}]}),
        ),
        read.clone(),
        ("play_step", json!({"ticks":1})),
        read,
    ]);
    for reply in &replies {
        assert_eq!(reply["isError"], false, "{reply}");
    }
    assert_eq!(
        replies[2]["content"][0]["text"],
        replies[3]["content"][0]["text"]
    );
    let authored = body(&replies[2]);
    assert_eq!(
        authored["cols"],
        json!(["key", "node_id", "z", "visible", "modal", "binds", "rect_px"])
    );
    assert_eq!(authored["routes"]["ui_accept"], "confirm");
    assert_eq!(replies[5], replies[7]);
    let live = body(&replies[5]);
    assert_eq!(live["modal_floor"], 4);
    let button = &live["nodes"][0];
    assert_eq!(button["key"], "confirm");
    assert_eq!(button["node_id"], "button");
    assert_eq!(button["layer"], 5);
    assert_eq!(
        button["visual_rect"],
        json!({"x":30.0,"y":40.0,"w":12.0,"h":16.0})
    );
    assert_eq!(
        button["hit_rect"],
        json!({"x":18.0,"y":30.0,"w":36.0,"h":36.0})
    );
    assert_eq!(button["focused"], true);
    assert_eq!(button["fate_ordinal"], 1);
    assert_eq!(live["nodes"][1]["fate_ordinal"], 0);
    assert_eq!(live["nodes"][1]["focused"], false);
    let after = body(&replies[9]);
    assert_eq!(after["nodes"].as_array().unwrap().len(), 1);
    assert!(after["nodes"][0]["fate_ordinal"].is_null());
}
