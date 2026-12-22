mod cook;
mod dcc;
mod determinism;
mod import;
mod lookdev;
mod mcp;
mod qa_gate;
mod relay_bench;
mod stage;
mod ui_lab;
mod vfx_lab;
use std::{
    env, fs,
    io::Write,
    path::{Component, Path},
};
use strata_app::{AppConfig, HeadlessHostApp, HostApp};
use strata_core::{
    Bitboard64, BuildingState16B, DetHasher, EntityDelta24B, FxEvent32B, Pcg32, Planar8x8,
    PoseInstance80B,
};
use strata_server::{ServerConfig, ShardDrainState};

const FIXTURE_TICKS: u32 = 120;
const FIXTURE_HASH: u64 = 0xce55_a5f5_6b9e_bc2f;
const USAGE: &str =
    "usage: strata verify | sim [--ticks N] | pack [--lint] PATH | init DIR | dev [--port PORT] [--headless [--ticks N]] | ui-lab --out PNG [--width W] [--height H] | vfx-lab <FILE | --builtin energy-beam|detonation> --out PNG [--tonemap aces|agx|agx-punchy] | lookdev --out PNG [--glb FILE] [--hdr FILE] [--tonemap aces|agx|agx-punchy] [--interior] [--debug-albedo] [--ref IMAGE] [--gate-strict] | import ... | cook [--target TARGET] [--profile PROFILE] [--verify-lock] ... | qa-gate ... | dcc run ... | mcp [--project DIR] [--dump-tools] | tool NAME [--project DIR] [--args JSON] | relay-bench [--sessions N] [--rooms R] [--seats S] [--ticks T] [--json] | determinism run|compare [--suite organic] [--shard K/N] ...";
use strata_render::FramePacket;
fn fixture(ticks: u32) -> u64 {
    let mut rng = Pcg32::from_seed(1);
    let mut h = DetHasher::new();
    for _ in 0..ticks {
        h.write_u32(rng.next_u32())
    }
    h.finish()
}
#[derive(serde::Deserialize)]
struct Resource {
    id: String,
    path: String,
}
impl strata_spec::Record for Resource {
    fn id(&self) -> &str {
        &self.id
    }
    fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("id: must not be empty".into());
        }
        if self.path.is_empty()
            || Path::new(&self.path)
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err("path: must be relative to the bundle".into());
        }
        Ok(())
    }
}
fn pack(path: &Path) -> Result<(), String> {
    let manifest = if path.is_dir() {
        path.join("manifest.json")
    } else {
        path.to_owned()
    };
    let source = manifest.display().to_string();
    let manifest = manifest
        .canonicalize()
        .map_err(|e| format!("{source}: {e}"))?;
    let root = manifest.parent().ok_or("missing manifest parent")?;
    let bytes = fs::read(&manifest).map_err(|e| format!("{source}: {e}"))?;
    let candidate = strata_spec::Candidate::<Resource>::decode(&source, &bytes, 1)
        .map_err(|e| e.to_string())?;
    let mut hashes = Vec::with_capacity(candidate.bundle().records.len());
    for resource in &candidate.bundle().records {
        let file = root
            .join(&resource.path)
            .canonicalize()
            .map_err(|e| format!("{source}: {}: {}: {e}", resource.id, resource.path))?;
        if !file.starts_with(root) {
            return Err(format!(
                "{source}: {}: resource outside bundle",
                resource.id
            ));
        }
        if !file.is_file() {
            return Err(format!(
                "{source}: {}: resource is not a regular file",
                resource.id
            ));
        }
        let data = fs::read(file).map_err(|e| format!("{source}: {}: {e}", resource.id))?;
        hashes.push((&resource.id, strata_spec::digest(&data)));
    }
    for (id, hash) in hashes {
        println!("{id} {hash:016x}");
    }
    println!("manifest {:016x}", candidate.content_digest());
    Ok(())
}
#[derive(Default)]
struct Preview {
    ticks: u64,
}

impl HostApp for Preview {
    fn step(&mut self) {
        self.ticks += 1;
    }
    fn frame(&self) -> FramePacket<'_> {
        FramePacket::triangles(
            &[[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.5, 0.]],
            [0., 0., 0., 1.],
        )
    }
}
fn verify() -> Result<(), String> {
    let hash = fixture(FIXTURE_TICKS);
    let mut occupancy = BuildingState16B::new_planar(1, 2, Bitboard64::<Planar8x8>::full().bits);
    let damage = occupancy.damage_and_collapse(0xff00);
    let delta = EntityDelta24B {
        entity_id: 0xaabb_ccdd,
        pos_x_mm: -42,
        ..EntityDelta24B::default()
    };
    let bytes = delta.to_bytes();
    if hash != FIXTURE_HASH
        || size_of::<PoseInstance80B>() != 80
        || size_of::<FxEvent32B>() != 32
        || size_of::<BuildingState16B>() != 16
        || size_of::<EntityDelta24B>() != 24
        || bytes[..8] != [0xdd, 0xcc, 0xbb, 0xaa, 0xd6, 0xff, 0xff, 0xff]
        || EntityDelta24B::from_bytes(bytes) != delta
        || (damage, occupancy.occupancy) != ((8, 48), 0xff)
    {
        return Err("fixture mismatch".into());
    }
    println!("verified {hash:016x}");
    Ok(())
}

fn dev(mut args: &[&str]) -> Result<(), String> {
    let mut port = None;
    let mut ticks = None;
    let mut headless = false;
    while !args.is_empty() {
        args = match args {
            ["--port", value, rest @ ..] if port.is_none() => {
                port = Some(value.parse().map_err(|_| "invalid port")?);
                rest
            }
            ["--headless", rest @ ..] if !headless => {
                headless = true;
                rest
            }
            ["--ticks", value, rest @ ..] if ticks.is_none() => {
                ticks = Some(value.parse().map_err(|_| "invalid ticks")?);
                rest
            }
            _ => return Err(USAGE.into()),
        };
    }
    let dev_port = port.unwrap_or(0);
    ServerConfig {
        bind: ([127, 0, 0, 1], dev_port).into(),
        max_clients: 1,
        drain: ShardDrainState::Ok,
    }
    .validate()
    .map_err(|e| e.to_string())?;
    let config = AppConfig {
        dev_port,
        ..AppConfig::default()
    };
    if headless {
        let ticks = ticks.unwrap_or(FIXTURE_TICKS);
        let mut host = HeadlessHostApp::new(&config, Preview::default())?;
        host.run(ticks);
        println!("previewed {} ticks", host.app.ticks);
        Ok(())
    } else if ticks.is_some() {
        Err("--ticks requires --headless".into())
    } else {
        strata_app::run_window(config, Preview::default())
    }
}

fn init(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    let manifest = path.join("manifest.json");
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&manifest);
    let mut file = result.map_err(|e| format!("{}: {e}", manifest.display()))?;
    file.write_all(b"{\"version\":1,\"records\":[]}\n")
        .map_err(|e| format!("{}: {e}", manifest.display()))
}

fn main() -> Result<std::process::ExitCode, String> {
    use std::process::ExitCode;
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["verify"] => verify(),
        ["vfx-lab", rest @ ..] => vfx_lab::run(rest),
        ["lookdev", rest @ ..] if rest.contains(&"--gate-strict") => {
            use strata_spec::qa::QaStatusV1;
            return Ok(match lookdev::strict(rest)? {
                QaStatusV1::Pass => ExitCode::SUCCESS,
                QaStatusV1::Fail => ExitCode::FAILURE,
                QaStatusV1::Hold => ExitCode::from(2),
            });
        }
        ["lookdev", rest @ ..] => lookdev::run(rest),
        ["import", rest @ ..] => import::run(rest),
        ["cook", rest @ ..] => cook::run(rest),
        ["qa-gate", rest @ ..] => qa_gate::run(rest),
        ["dcc", rest @ ..] => dcc::run(rest),
        ["sim"] => {
            println!("{:016x}", fixture(FIXTURE_TICKS));
            Ok(())
        }
        ["sim", "--ticks", n] => {
            println!("{:016x}", fixture(n.parse().map_err(|_| "invalid ticks")?));
            Ok(())
        }
        ["pack", p] | ["pack", "--lint", p] => pack(Path::new(p)),
        ["init", p] => init(Path::new(p)),
        ["dev", rest @ ..] => dev(rest),
        ["ui-lab", rest @ ..] => ui_lab::run_ui_lab(rest),
        ["mcp", rest @ ..] => mcp::run_server(rest),
        ["tool", name, rest @ ..] => mcp::run_tool(name, rest),
        ["relay-bench", rest @ ..] => relay_bench::run(rest),
        ["determinism", rest @ ..] => determinism::run(rest),
        ["--help" | "-h" | "help"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }?;
    Ok(ExitCode::SUCCESS)
}
