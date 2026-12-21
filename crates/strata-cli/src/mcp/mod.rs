//! Built-in agent MCP server: JSON-RPC 2.0 over stdio, hand-written on
//! `serde_json`.
//!
//! One [`TOOLS`] table serves both `strata mcp` (`tools/call`) and
//! `strata tool <name>`, so both surfaces print the same bytes (`INV-24`).
//! Twelve core tools are listed by default; seven optional toolsets are
//! listed after `tools_enable` or a first direct call into them.

mod base;
mod engine;
mod extra;
mod resources;
pub mod session;

use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

use serde_json::{json, Value};

pub use session::Session;

/// A tool failure. The body is returned with `isError: true`.
#[derive(Debug)]
pub struct ToolError(pub Value);

pub type ToolResult = Result<Value, ToolError>;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Toolset {
    Core,
    Profile,
    Ui,
    Render,
    Net,
    Anim,
    Guest,
    Mind,
}

impl Toolset {
    pub const OPTIONAL: [Toolset; 7] = [
        Self::Profile,
        Self::Ui,
        Self::Render,
        Self::Net,
        Self::Anim,
        Self::Guest,
        Self::Mind,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Profile => "profile",
            Self::Ui => "ui",
            Self::Render => "render",
            Self::Net => "net",
            Self::Anim => "anim",
            Self::Guest => "guest",
            Self::Mind => "mind",
        }
    }
    fn bit(self) -> u8 {
        match self {
            Self::Core => 0,
            Self::Profile => 1,
            Self::Ui => 2,
            Self::Render => 4,
            Self::Net => 8,
            Self::Anim => 16,
            Self::Guest => 32,
            Self::Mind => 64,
        }
    }
    pub fn parse(name: &str) -> Option<Self> {
        Self::OPTIONAL.into_iter().find(|t| t.name() == name)
    }
}

pub struct ToolSpec {
    /// Canonical `snake_case` name.
    pub name: &'static str,
    pub toolset: Toolset,
    /// At most 120 characters.
    pub summary: &'static str,
    /// Compact JSON Schema.
    pub input_schema: &'static str,
    pub call: fn(&mut Session, &Value) -> ToolResult,
}

macro_rules! tool {
    ($name:literal, $set:ident, $f:path, $summary:literal, $schema:literal) => {
        ToolSpec {
            name: $name,
            toolset: Toolset::$set,
            summary: $summary,
            input_schema: $schema,
            call: $f,
        }
    };
}

/// Every tool, core first. One row per tool.
pub const TOOLS: &[ToolSpec] = &[
    tool!("project_init", Core, base::project_init,
        "Open or create a project (strata.project.json, scenes/, behaviors/). Never overwrites.",
        r#"{"type":"object","properties":{"path":{"type":"string"},"name":{"type":"string"},"scene":{"type":"string"},"actions":{"type":"array","items":{"type":"string"}}}}"#),
    tool!("scene_read", Core, base::scene_read,
        "Read a scene: full doc, summary, selected ids/component, or typed ops since diff_from.",
        r#"{"type":"object","properties":{"scene":{"type":"string"},"ids":{"type":"array"},"component":{"type":"string"},"summary":{"type":"boolean"},"diff_from":{"type":"integer"}}}"#),
    tool!("scene_patch", Core, base::scene_patch,
        "Apply typed ops atomically (strata://schema/patch). Returns rev, touched keys, errors.",
        r#"{"type":"object","properties":{"ops":{"type":"array"},"expect_rev":{"type":"integer"},"scene":{"type":"string"},"dry_run":{"type":"boolean"},"label":{"type":"string"}},"required":["ops"]}"#),
    tool!("scene_revert", Core, base::scene_revert,
        "Append a revision equal to an earlier one.",
        r#"{"type":"object","properties":{"to_rev":{"type":"integer"},"scene":{"type":"string"}},"required":["to_rev"]}"#),
    tool!("behavior_write", Core, base::behavior_write,
        "Validate, compile and write behaviors/<name>.behavior.json; optionally attach to entities.",
        r#"{"type":"object","properties":{"name":{"type":"string"},"source":{"type":"object"},"attach_to":{"type":"array"},"dry_run":{"type":"boolean"}},"required":["name","source"]}"#),
    tool!("critic_check", Core, base::critic_check,
        "Static scene and behavior lints, errors first, with fix patches.",
        r#"{"type":"object","properties":{"scene":{"type":"string"},"only":{"type":"array"},"limit":{"type":"integer"}}}"#),
    tool!("critic_play", Core, base::critic_play,
        "Run a scripted scenario headlessly. Verdict per goal with causal blame and jump traces.",
        r#"{"type":"object","properties":{"scenario":{},"seeds":{"type":"array"},"save":{"type":"string"},"expect_rev":{"type":"integer"}},"required":["scenario"]}"#),
    tool!("play_step", Core, base::play_step,
        "Step the live world (queued patches apply next tick). Optional select returns a query.",
        r#"{"type":"object","properties":{"ticks":{"type":"integer"},"inputs":{"type":"array"},"reset":{"type":"boolean"},"select":{"type":"string"}}}"#),
    tool!("play_query", Core, base::play_query,
        "Stamped table: entities|ui|fates|jumps|triggers|vars|smart_slots, at_tick or since; tag_prefix filters by tag.",
        r#"{"type":"object","properties":{"select":{"type":"string"},"ids":{"type":"array"},"tag_prefix":{"type":"string"},"at_tick":{"type":"integer"},"since":{"type":"integer"},"limit":{"type":"integer"}},"required":["select"]}"#),
    tool!("play_fates", Core, base::play_fates,
        "Terminal input fates (ui, guard margin, gameplay) from the live world or last critic_play.",
        r#"{"type":"object","properties":{"source":{"enum":["play","critic"]},"action":{"type":"string"},"from":{"type":"integer"},"to":{"type":"integer"},"limit":{"type":"integer"}}}"#),
    tool!("explain_code", Core, base::explain,
        "Explain RULE_/PROJ_/RUN_ codes or component:, op:, guard:, tool: topics.",
        r#"{"type":"object","properties":{"code":{"type":"string"}},"required":["code"]}"#),
    tool!("tools_enable", Core, base::tools_enable,
        "Enable optional toolsets: profile, ui, render, net, anim, guest, mind.",
        r#"{"type":"object","properties":{"toolsets":{"type":"array","items":{"enum":["profile","ui","render","net","anim","guest","mind","all"]}}},"required":["toolsets"]}"#),
    tool!("profile_blame", Profile, extra::profile_blame,
        "Rank phases or entities by deterministic work units over the live session.",
        r#"{"type":"object","properties":{"by":{"enum":["phase","entity"]},"from":{"type":"integer"},"to":{"type":"integer"},"limit":{"type":"integer"}}}"#),
    tool!("profile_ticks", Profile, extra::profile_ticks,
        "Per-tick phase work units and dirty pages of the live session.",
        r#"{"type":"object","properties":{"from":{"type":"integer"},"to":{"type":"integer"},"limit":{"type":"integer"}}}"#),
    tool!("replay_verify", Profile, extra::replay_verify,
        "Re-simulate the live session tape segment by segment and report the first mismatch.",
        r#"{"type":"object","properties":{}}"#),
    tool!("ui_tree", Ui, extra::ui_tree,
        "UI nodes top-down with the node that would consume each action.",
        r#"{"type":"object","properties":{"scene":{"type":"string"},"view":{"type":"string","enum":["authored","resolved"]}}}"#),
    tool!("critic_check_ui", Ui, extra::critic_check_ui,
        "UI layout lints for one viewport: offscreen, zero area, modal without exit.",
        r#"{"type":"object","properties":{"scene":{"type":"string"},"viewport":{"type":"array"}}}"#),
    tool!("render_cluster_preview", Render, extra::render_cluster_preview,
        "Headless clustered-light assignment of N synthetic lights; per-slice and per-tile load.",
        r#"{"type":"object","properties":{"lights":{"type":"integer"},"cap":{"type":"integer"}}}"#),
    tool!("render_stats", Render, extra::render_stats,
        "Headless clustered-light stats for the scene's point and spot lights.",
        r#"{"type":"object","properties":{"scene":{"type":"string"},"eye":{"type":"array"},"target":{"type":"array"}}}"#),
    tool!("net_relay_bench", Net, extra::net_relay_bench,
        "Run the pure input relay benchmark (default 5,000 seats in 250 rooms).",
        r#"{"type":"object","properties":{"sessions":{"type":"integer"},"rooms":{"type":"integer"},"seats":{"type":"integer"},"ticks":{"type":"integer"}}}"#),
    tool!("net_rollback_selftest", Net, extra::net_rollback_selftest,
        "Run N rollback peers with latency; check every peer converges on the reference digest.",
        r#"{"type":"object","properties":{"peers":{"type":"integer"},"ticks":{"type":"integer"},"delay":{"type":"integer"}}}"#),
    tool!("render_meshlet_cull", Render, engine::render_meshlet_cull,
        "Build meshlets for a sphere behind a wall and run two frames of 2-phase Hi-Z culling; per-phase counts.",
        r#"{"type":"object","properties":{"rings":{"type":"integer"},"lod_px":{"type":"number"},"occluder":{"type":"boolean"}}}"#),
    tool!("render_gi_probe", Render, engine::render_gi_probe,
        "Radiance-cascade SDF probe irradiance near an emissive wall, optionally behind an occluder.",
        r#"{"type":"object","properties":{"position":{"type":"array"},"normal":{"type":"array"},"emissive":{"type":"array"},"occluder":{"type":"boolean"}}}"#),
    tool!("render_cloud_sample", Render, engine::render_cloud_sample,
        "March one view ray through the volumetric cloud shell: transmittance and in-scatter.",
        r#"{"type":"object","properties":{"eye":{"type":"array"},"dir":{"type":"array"},"sun":{"type":"array"},"coverage":{"type":"number"},"time":{"type":"number"}}}"#),
    tool!("render_particles_step", Render, engine::render_particles_step,
        "Emit and step a particle pool on the CPU reference path; alive counts, draw args, digest.",
        r#"{"type":"object","properties":{"max":{"type":"integer"},"burst":{"type":"integer"},"rate":{"type":"integer"},"steps":{"type":"integer"},"dt":{"type":"number"},"seed":{"type":"integer"}}}"#),
    tool!("render_decal_drs_check", Render, engine::render_decal_drs_check,
        "Froxel decal culling stats plus a dynamic-resolution governor run against a synthetic GPU load.",
        r#"{"type":"object","properties":{"decals":{"type":"integer"},"cap":{"type":"integer"},"load_ms":{"type":"number"},"frames":{"type":"integer"},"capture_frames":{"type":"integer"}}}"#),
    tool!("net_gateway_selftest", Net, engine::net_gateway_selftest,
        "WebSocket and WebTransport peers relay inputs through the browser gateway; checks identical bytes.",
        r#"{"type":"object","properties":{"ticks":{"type":"integer"}}}"#),
    tool!("net_snapshot_delta", Net, engine::net_snapshot_delta,
        "Baseline-delta snapshot size vs a full snapshot (synthetic crowd or live:true); checks the rebuilt hash.",
        r#"{"type":"object","properties":{"live":{"type":"boolean"},"statics":{"type":"integer"},"movers":{"type":"integer"},"ticks":{"type":"integer"}}}"#),
    tool!("anim_graph_step", Anim, engine::anim_graph_step,
        "Step a blend-space and gesture animation graph; active state, events, transitions, socket pose.",
        r#"{"type":"object","properties":{"ticks":{"type":"integer"},"speed":{"type":"number"},"gesture_at":{"type":"integer"},"socket":{"type":"string"}}}"#),
    tool!("guest_wasm_run", Guest, engine::guest_wasm_run,
        "Run a fuel-metered WebAssembly export (built-in demo or wasm_hex); results, trap, fuel, state hash.",
        r#"{"type":"object","properties":{"wasm_hex":{"type":"string"},"export":{"type":"string"},"args":{"type":"array"},"fuel":{"type":"integer"}}}"#),
    tool!("mind_step", Mind, engine::mind_step,
        "Perceive from the live world, validate a proposal or run the utility fallback, commit it as an event.",
        r#"{"type":"object","properties":{"agent":{"type":"string"},"actions":{"type":"array"},"proposal":{},"fallback":{"type":"object"},"radius_m":{"type":"number"},"budget_bytes":{"type":"integer"}},"required":["agent","actions"]}"#),
];

/// `scene.patch` and `scene_patch` name the same tool.
pub fn canonical_name(name: &str) -> String {
    name.trim().replace('.', "_")
}

pub fn find_tool(name: &str) -> Option<&'static ToolSpec> {
    let n = canonical_name(name);
    TOOLS.iter().find(|t| t.name == n)
}

/// Response bodies above this size are replaced by an error.
pub const MAX_RESPONSE: usize = 64 * 1024;
/// Requests above this size are rejected.
pub const MAX_REQUEST: usize = 1 << 20;

pub struct CallOutcome {
    /// Compact JSON text: the result or the error body.
    pub text: String,
    pub is_error: bool,
    /// The call enabled a toolset, so `tools/list` changed.
    pub list_changed: bool,
}

impl Session {
    pub fn is_enabled(&self, set: Toolset) -> bool {
        set == Toolset::Core || self.enabled & set.bit() != 0
    }

    /// Enables a toolset; returns `true` when it was off.
    pub fn enable(&mut self, set: Toolset) -> bool {
        let was = self.is_enabled(set);
        self.enabled |= set.bit();
        !was
    }

    pub fn listed_tools(&self) -> impl Iterator<Item = &'static ToolSpec> + '_ {
        TOOLS.iter().filter(|t| self.is_enabled(t.toolset))
    }

    /// Calls one tool. `None` when the name is unknown.
    pub fn call(&mut self, name: &str, args: &Value) -> Option<CallOutcome> {
        let spec = find_tool(name)?;
        let before = self.enabled;
        self.enable(spec.toolset);
        let empty = json!({});
        let args = if args.is_null() { &empty } else { args };
        let (mut value, mut is_error) = if !args.is_object() {
            (
                json!({ "error": "invalid_arguments", "hint": "Arguments must be a JSON object." }),
                true,
            )
        } else {
            match (spec.call)(self, args) {
                Ok(v) => (v, false),
                Err(ToolError(v)) => (v, true),
            }
        };
        let mut text = value.to_string();
        if text.len() > MAX_RESPONSE {
            value = json!({ "error": "response_too_large", "bytes": text.len(),
                "hint": "Narrow the request with ids, component, summary or limit." });
            is_error = true;
            text = value.to_string();
        }
        Some(CallOutcome {
            text,
            is_error,
            list_changed: self.enabled != before,
        })
    }
}

fn tool_entry(t: &ToolSpec) -> Value {
    json!({
        "name": t.name,
        "description": t.summary,
        "inputSchema": serde_json::from_str::<Value>(t.input_schema).unwrap_or(Value::Null),
    })
}

pub fn tools_list(session: &Session) -> Value {
    json!({ "tools": session.listed_tools().map(tool_entry).collect::<Vec<_>>() })
}

fn response(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Handles one JSON-RPC line and returns the lines to write (notifications
/// first, then the response).
pub fn handle_line(session: &mut Session, line: &str) -> Vec<Value> {
    if line.len() > MAX_REQUEST {
        return vec![rpc_error(&Value::Null, -32600, "request exceeds 1 MiB")];
    }
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return vec![rpc_error(
                &Value::Null,
                -32700,
                &format!("parse error: {e}"),
            )]
        }
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str);
    let (Some(method), true) = (method, msg.get("jsonrpc") == Some(&json!("2.0"))) else {
        return vec![rpc_error(
            &id.unwrap_or(Value::Null),
            -32600,
            "invalid request",
        )];
    };
    let Some(id) = id else {
        // Notifications (including `notifications/initialized`) need no reply.
        return Vec::new();
    };
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            vec![response(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": true }, "resources": {} },
                    "serverInfo": { "name": "strata", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Call project_init, then scene_patch/behavior_write, critic_check and critic_play. Schemas: resources/read strata://schema/*.",
                }),
            )]
        }
        "ping" => vec![response(&id, json!({}))],
        "tools/list" => vec![response(&id, tools_list(session))],
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return vec![rpc_error(&id, -32602, "tools/call needs params.name")];
            };
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            match session.call(name, &args) {
                None => vec![rpc_error(&id, -32602, &format!("unknown tool '{name}'"))],
                Some(out) => {
                    // The list change is announced before the reply, so a
                    // client sees it no later than the call's result.
                    let mut lines = Vec::new();
                    if out.list_changed {
                        lines.push(json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }));
                    }
                    lines.push(response(
                        &id,
                        json!({ "content": [ { "type": "text", "text": out.text } ], "isError": out.is_error }),
                    ));
                    lines
                }
            }
        }
        "resources/list" => vec![response(&id, resources::list())],
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match resources::read(uri) {
                Some(text) => vec![response(
                    &id,
                    json!({ "contents": [ { "uri": uri, "mimeType": "application/json", "text": text } ] }),
                )],
                None => vec![rpc_error(
                    &id,
                    -32002,
                    &format!("resource not found: {uri}"),
                )],
            }
        }
        _ => vec![rpc_error(
            &id,
            -32601,
            &format!("method not found: {method}"),
        )],
    }
}

/// Serves JSON-RPC lines until end of input. Stdout carries protocol
/// messages only.
pub fn serve(
    session: &mut Session,
    input: impl BufRead,
    mut output: impl Write,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        for msg in handle_line(session, &line) {
            writeln!(output, "{msg}")?;
        }
        output.flush()?;
    }
    Ok(())
}

fn parse_project(args: &[&str]) -> Result<(PathBuf, Vec<String>), String> {
    let mut project = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--project" if project.is_none() && i + 1 < args.len() => {
                project = Some(PathBuf::from(args[i + 1]));
                i += 2;
            }
            other => {
                rest.push(other.to_owned());
                i += 1;
            }
        }
    }
    let root = match project {
        Some(p) => p,
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    Ok((root, rest))
}

/// `strata mcp [--project DIR] [--dump-tools]`.
pub fn run_server(args: &[&str]) -> Result<(), String> {
    let (root, rest) = parse_project(args)?;
    match rest.as_slice() {
        [] => {}
        [flag] if flag == "--dump-tools" => {
            for t in TOOLS {
                println!(
                    "{:<24} {:<8} {:>4} B",
                    t.name,
                    t.toolset.name(),
                    tool_entry(t).to_string().len()
                );
            }
            return Ok(());
        }
        _ => return Err("usage: strata mcp [--project DIR] [--dump-tools]".into()),
    }
    let mut session = Session::new(root);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(&mut session, stdin.lock(), stdout.lock()).map_err(|e| e.to_string())
}

/// `strata tool <NAME> [--project DIR] [--args JSON]`: same handler and the
/// same bytes as MCP `tools/call`.
pub fn run_tool(name: &str, args: &[&str]) -> Result<(), String> {
    let (root, rest) = parse_project(args)?;
    let json_args = match rest.as_slice() {
        [] => json!({}),
        [flag, text] if flag == "--args" => {
            serde_json::from_str(text).map_err(|e| format!("--args: {e}"))?
        }
        _ => return Err("usage: strata tool <NAME> [--project DIR] [--args JSON]".into()),
    };
    let mut session = Session::new(root);
    let out = session
        .call(name, &json_args)
        .ok_or_else(|| format!("unknown tool '{name}'"))?;
    println!("{}", out.text);
    if out.is_error {
        Err(format!("tool '{}' reported an error", canonical_name(name)))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_tools_list_has_twelve_core_tools_within_budget() {
        let session = Session::new(PathBuf::from("."));
        let reply = &handle_line(
            &mut Session::new(PathBuf::from(".")),
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        )[0];
        let names: Vec<_> = session.listed_tools().map(|t| t.name).collect();
        assert_eq!(names.len(), 12, "{names:?}");
        let bytes = reply.to_string().len();
        assert!(bytes <= 7200, "tools/list is {bytes} B");
    }

    #[test]
    fn table_is_well_formed() {
        let mut seen = std::collections::BTreeSet::new();
        for t in TOOLS {
            assert!(seen.insert(t.name), "duplicate {}", t.name);
            assert!(t.summary.len() <= 120, "{} summary too long", t.name);
            assert!(
                t.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{}",
                t.name
            );
            let schema: Value = serde_json::from_str(t.input_schema).expect(t.name);
            assert_eq!(schema["type"], "object", "{}", t.name);
        }
        assert_eq!(find_tool("scene.patch").unwrap().name, "scene_patch");
        assert_eq!(
            find_tool("critic.check_ui").unwrap().name,
            "critic_check_ui"
        );
        assert!(find_tool("nope").is_none());
    }

    #[test]
    fn protocol_errors_use_json_rpc_codes() {
        let mut s = Session::new(PathBuf::from("."));
        let code = |v: &[Value]| v[0]["error"]["code"].as_i64();
        assert_eq!(code(&handle_line(&mut s, "{")), Some(-32700));
        assert_eq!(code(&handle_line(&mut s, r#"{"id":1}"#)), Some(-32600));
        assert_eq!(
            code(&handle_line(
                &mut s,
                r#"{"jsonrpc":"2.0","id":1,"method":"x"}"#
            )),
            Some(-32601)
        );
        assert_eq!(
            code(&handle_line(
                &mut s,
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"nope"}}"#
            )),
            Some(-32602)
        );
        assert!(handle_line(
            &mut s,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
        )
        .is_empty());
    }
}
