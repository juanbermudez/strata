use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use strata_core::DetHasher;
use strata_net::{
    digest_probe::{
        run_probe_session, ProbeColumnDigest, ProbePageDigest, ProbeRowEntry, ProbeableState,
        ProbedFieldDiff,
    },
    Tick,
};
use strata_world::{Component, NameTag, PagedColumn, SceneDoc, Transform3D, World, PAGE_ROWS};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const WAIT: Duration = Duration::from_secs(10);

fn strata() -> Command {
    Command::new(env!("CARGO_BIN_EXE_strata"))
}

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "strata-attach-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let project = Self(path);
        project.tool("project_init", &json!({}));
        project
    }

    fn tool(&self, name: &str, args: &Value) -> Value {
        let output = strata()
            .args(["tool", name, "--project"])
            .arg(&self.0)
            .args(["--args", &args.to_string()])
            .output()
            .unwrap();
        assert!(
            !output.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    addr: SocketAddr,
}

impl Server {
    fn start(project: &Project, requests: usize, extra: &[&str]) -> Self {
        let mut server = Self {
            child: strata()
                .args([
                    "dev",
                    "--headless",
                    "--ticks",
                    "1",
                    "--mcp",
                    "127.0.0.1:0",
                    "--mcp-requests",
                    &requests.to_string(),
                    "--project",
                ])
                .arg(&project.0)
                .args(extra)
                .env("STRATA_MCP_TOKEN", TOKEN)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
            addr: "127.0.0.1:0".parse().unwrap(),
        };
        let stdout = server.child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let mut output = BufReader::new(stdout);
            let result = output.read_line(&mut line);
            let _ = tx.send(result.map(|_| line));
            let _ = std::io::copy(&mut output, &mut std::io::sink());
        });
        let line = rx.recv_timeout(WAIT).unwrap().unwrap();
        server.addr = line
            .trim_end()
            .strip_prefix("mcp listening on http://")
            .expect(&line)
            .parse()
            .unwrap();
        assert_ne!(server.addr.port(), 0);
        server
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect_timeout(&self.addr, WAIT).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream
    }

    fn http(&self, token: &str, body: &str, length: usize) -> (u16, Value) {
        let mut stream = self.connect();
        write!(stream, "POST / HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nContent-Length: {length}\r\n\r\n{body}", self.addr).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let code = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (code, serde_json::from_str(body).unwrap())
    }

    fn wait(&mut self) {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            assert!(
                Instant::now() < deadline,
                "MCP did not stop at its request limit"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn rpc(name: &str, args: Value) -> String {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
        .to_string()
}

fn tool_result(response: &Value) -> (bool, Value) {
    let result = &response["result"];
    (
        result["isError"].as_bool().unwrap(),
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap(),
    )
}

fn add(id: &str, components: Value) -> Value {
    json!({"op":"add_entity","id":id,"record":{"components":components}})
}

#[test]
fn dev_rejects_invalid_endpoints_and_tokens_before_listening() {
    for (addr, token, expected) in [
        ("0.0.0.0:9100", TOKEN, "loopback"),
        ("192.0.2.1:9100", TOKEN, "loopback"),
        ("127.0.0.1:8742", TOKEN, "reserved development port"),
        ("127.0.0.1:0", "ab01", "invalid bearer token"),
        ("127.0.0.1:0", &format!("{TOKEN}0"), "invalid bearer token"),
        ("127.0.0.1:0", &"g".repeat(64), "invalid bearer token"),
    ] {
        let output = strata()
            .args(["dev", "--headless", "--mcp", addr, "--mcp-token", token])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
    for (flags, expected) in [
        (["--port", "8742"], "reserved port 8742"),
        (["--ticks", "1"], "--ticks requires --headless"),
    ] {
        let output = strata()
            .args(["dev", "--mcp", "127.0.0.1:0", "--mcp-token", TOKEN])
            .args(flags)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[test]
fn http_attach_requires_bearer_and_is_read_only_by_default() {
    let project = Project::new();
    let mut server = Server::start(&project, 2, &["--mcp-token", TOKEN]);
    let read = rpc("scene_read", json!({}));
    let wrong = format!("{}0", &TOKEN[..TOKEN.len() - 1]);
    assert_eq!(server.http(&wrong, &read, read.len()).0, 401);
    assert_eq!(server.http(TOKEN, "", (1 << 20) + 1).0, 413);
    let (status, response) = server.http(TOKEN, &read, read.len());
    assert_eq!(status, 200);
    let (error, result) = tool_result(&response);
    assert!(!error, "{result}");
    assert_eq!(result["scene"], "main");

    let patch = rpc("scene_patch", json!({"ops":[add("sample", json!({}))]}));
    let (status, response) = server.http(TOKEN, &patch, patch.len());
    assert_eq!(status, 200);
    let (error, result) = tool_result(&response);
    assert!(error);
    assert_eq!(result["error"], "read_only_mode");
    server.wait();

    let mut server = Server::start(&project, 1, &["--allow-writes"]);
    let (status, response) = server.http(TOKEN, &patch, patch.len());
    assert_eq!(status, 200);
    let (error, result) = tool_result(&response);
    assert!(!error, "{result}");
    assert_eq!(result["rev"], 1);
    server.wait();
    assert_eq!(project.tool("scene_read", &json!({}))["rev"], 1);
}

#[test]
fn raw_attach_requires_authorization_for_each_rpc_line() {
    let project = Project::new();
    let mut server = Server::start(&project, 2, &[]);
    let read = rpc("scene_read", json!({}));
    let mut reader = BufReader::new(server.connect());
    writeln!(
        reader.get_mut(),
        "Authorization: Bearer {TOKEN}\n{read}\n{read}"
    )
    .unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert!(!tool_result(&response).0);
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["error"],
        "unauthorized"
    );

    let mut reader = BufReader::new(server.connect());
    writeln!(
        reader.get_mut(),
        "Authorization: Bearer {TOKEN}\r\n\r\n{read}"
    )
    .unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert!(!tool_result(&serde_json::from_str(&line).unwrap()).0);
    server.wait();
}

#[test]
fn pixel_inspection_reports_hit_cluster_and_occlusion() {
    let project = Project::new();
    let shape = json!({
        "transform": {"pos":[0,1,0]},
        "collider": {"shape":"box","half_extents":[1,1,1]},
    });
    let patch = project.tool("scene_patch", &json!({"ops":[
        add("second", shape.clone()),
        add("first", shape),
        add("local_light", json!({"transform":{"pos":[3,2,4]},"light":{"kind":"point","range":6,"intensity":2}})),
        add("overhead", json!({"transform":{},"light":{"kind":"directional","intensity":1}})),
    ]}));
    assert_eq!(patch["rev"], 1, "{patch}");
    let pixel = json!({"u":0.5,"v":0.5,"eye":[0,1,5],"target":[0,1,0]});
    let hit = project.tool("render_inspect_pixel", &pixel);
    assert_eq!(hit["hit"], true, "{hit}");
    assert_eq!(hit["hit_key"], "first");
    assert_eq!(hit["hit_kind"], "entity");
    assert_eq!(hit["world_pos"], json!([0.0, 1.0, 1.0]));
    assert_eq!(hit["normal"], json!([0.0, 0.0, 1.0]));
    assert!((hit["depth"].as_f64().unwrap() - 4.0).abs() < 1e-6);
    assert_eq!(hit["cluster"], json!([8, 4, 11]));
    assert_eq!(hit["cluster_slice"], 11);
    assert_eq!(hit["light_count"], 1);
    assert_eq!(hit["directional_lights"], 1);
    assert_eq!(hit["shadow_lit"], true);

    project.tool(
        "scene_patch",
        &json!({"ops":[add("occluder", json!({
            "transform":{"pos":[1.5,1.5,2.5]},
            "collider":{"shape":"sphere","radius":0.3}
        }))]}),
    );
    let hit = project.tool("render_inspect_pixel", &pixel);
    assert_eq!(hit["hit_key"], "first");
    assert_eq!(hit["shadow_lit"], false);

    let ground = project.tool(
        "render_inspect_pixel",
        &json!({"u":0.5,"v":0.5,"eye":[4,3,0],"target":[4,0,0]}),
    );
    assert_eq!(ground["hit_kind"], "ground", "{ground}");
    assert_eq!(ground["normal"], json!([0.0, 1.0, 0.0]));
    let miss = project.tool(
        "render_inspect_pixel",
        &json!({"u":0.5,"v":0.5,"eye":[4,3,0],"target":[4,4,0]}),
    );
    assert_eq!(miss["hit"], false);
    assert!(miss["cluster"].is_null());

    for args in [
        json!({"u":-0.001,"v":0.5}),
        json!({"u":0.5,"v":1.001}),
        json!({"u":1.00000001,"v":0.5}),
        json!({"u":0.5}),
        json!({"u":0.5,"v":0.5,"fov_deg":179}),
        json!({"u":0.5,"v":0.5,"eye":[0,1,0],"target":[0,1,0]}),
    ] {
        let error = project.tool("render_inspect_pixel", &args);
        assert_eq!(error["error"], "invalid_arguments", "{error}");
    }
}

#[test]
fn pixel_inspection_uses_capsule_caps_and_mesh_fallback() {
    let project = Project::new();
    let patch = project.tool(
        "scene_patch",
        &json!({"ops":[
            add("capsule", json!({
                "transform":{"pos":[0,2,0]},
                "collider":{"shape":"capsule","radius":0.5,"half_height":1.5}
            })),
            add("mesh_sample", json!({
                "transform":{"pos":[3,2,0],"scale":[1,1,2]},
                "mesh":{"asset":"sample.glb"}
            })),
        ]}),
    );
    assert_eq!(patch["rev"], 1, "{patch}");

    let cap = project.tool(
        "render_inspect_pixel",
        &json!({"u":0.5,"v":0.5,"eye":[0,5,0],"target":[0,2,0]}),
    );
    assert_eq!(cap["hit_key"], "capsule", "{cap}");
    assert_eq!(cap["normal"], json!([0.0, 1.0, 0.0]));
    assert_eq!(cap["depth"], 1.5);

    let mesh = project.tool(
        "render_inspect_pixel",
        &json!({"u":0.5,"v":0.5,"eye":[3,2,0],"target":[3,2,5]}),
    );
    assert_eq!(mesh["hit_key"], "mesh_sample", "{mesh}");
    assert_eq!(mesh["normal"], json!([0.0, 0.0, 1.0]));
    assert_eq!(mesh["depth"], 2.0);
}

struct WorldProbe<'a>(&'a World);

fn column_digest<T: Component>(column: u8, data: &PagedColumn<T>) -> ProbeColumnDigest {
    let mut h = DetHasher::new();
    data.fold_hash(&mut h);
    ProbeColumnDigest {
        column,
        digest: h.finish(),
    }
}

fn pages<T: Component>(column: &PagedColumn<T>) -> Vec<ProbePageDigest> {
    (0..column.page_count())
        .filter_map(|page| {
            let data = column.page(page)?;
            Some(ProbePageDigest {
                page: page as u32,
                occupied: data.occupied(),
                digest: data.digest(),
            })
        })
        .collect()
}

impl ProbeableState for WorldProbe<'_> {
    fn column_digests(&self) -> Vec<ProbeColumnDigest> {
        vec![
            column_digest(0, self.0.column::<NameTag>()),
            column_digest(1, self.0.column::<Transform3D>()),
        ]
    }

    fn page_digests(&self, column: u8) -> Vec<ProbePageDigest> {
        match column {
            0 => pages(self.0.column::<NameTag>()),
            1 => pages(self.0.column::<Transform3D>()),
            _ => Vec::new(),
        }
    }

    fn page_rows(&self, column: u8, page: u32) -> Vec<ProbeRowEntry> {
        (0..PAGE_ROWS)
            .filter_map(|row| {
                let id = self.0.entity_at(page * PAGE_ROWS as u32 + row as u32)?;
                let field_values = match column {
                    0 => vec![(
                        "tags".into(),
                        format!("{:?}", self.0.get::<NameTag>(id)?.tags),
                    )],
                    1 => {
                        let pos = self.0.get::<Transform3D>(id)?.pos;
                        vec![
                            ("pos.x".into(), pos.x.to_string()),
                            ("pos.y".into(), pos.y.to_string()),
                            ("pos.z".into(), pos.z.to_string()),
                        ]
                    }
                    _ => return None,
                };
                Some(ProbeRowEntry {
                    row: row as u8,
                    key: self.0.key_of(id)?.into(),
                    field_values,
                })
            })
            .collect()
    }
}

#[test]
fn real_world_column_adapter_localizes_a_field_on_the_second_page() {
    let mut doc = SceneDoc::new("sample");
    for i in 0..130 {
        let record =
            serde_json::from_value(json!({"components":{"transform":{"pos":[i,1,0]}}})).unwrap();
        doc.entities.insert(format!("item_{i:03}"), record);
    }
    let local = World::from_scene(&doc).unwrap();
    doc.entities
        .get_mut("item_085")
        .unwrap()
        .components
        .transform
        .as_mut()
        .unwrap()
        .pos[1] = 2.0;
    let remote = World::from_scene(&doc).unwrap();
    assert_eq!(local.column::<Transform3D>().page_count(), 3);
    assert_eq!(local.column::<Transform3D>().page_mask(1), u64::MAX);
    let report = run_probe_session(Tick(0), &WorldProbe(&local), &WorldProbe(&remote));
    assert_eq!(report.rounds, 3);
    assert!(report.bytes_exchanged > 0);
    assert_eq!(
        report.diffs,
        [ProbedFieldDiff {
            column: 1,
            page: 1,
            row: 21,
            key: "item_085".into(),
            field: "pos.y".into(),
            expected: "1".into(),
            actual: "2".into(),
        }]
    );
}
