use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new() -> Self {
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "strata-commands-{}-{}-{}",
            std::process::id(),
            seq,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_strata"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}
fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

#[test]
fn verify_matches_the_default_sim_fixture() {
    let verify = run(&["verify"]);
    let sim = run(&["sim"]);
    assert!(verify.status.success(), "{}", stderr(&verify));
    assert!(sim.status.success(), "{}", stderr(&sim));
    assert_eq!(stdout(&verify), format!("verified {}", stdout(&sim)));
    assert_eq!(stdout(&sim), "ce55a5f56b9ebc2f\n");
    assert_ne!(stdout(&run(&["sim", "--ticks", "5"])), stdout(&sim));
    assert!(!run(&["sim", "--ticks", "-1"]).status.success());
}

#[test]
fn init_and_pack_hash_manifest_and_content_without_overwriting() {
    let fixture = FixtureDir::new();
    let dir = fixture.0.to_str().unwrap();
    let manifest = fixture.0.join("manifest.json");
    assert!(run(&["init", dir]).status.success());
    assert!(run(&["pack", "--lint", dir]).status.success());
    fs::write(fixture.0.join("mesh.txt"), "hello").unwrap();
    let bytes = br#"{"version":1,"records":[{"id":"mesh","path":"mesh.txt"}]}"#;
    fs::write(&manifest, bytes).unwrap();
    let packed = run(&["pack", "--lint", dir]);
    assert!(packed.status.success(), "{}", stderr(&packed));
    assert_eq!(
        stdout(&packed),
        format!(
            "mesh a430d84680aabd0b\nmanifest {:016x}\n",
            strata_spec::digest(bytes)
        )
    );
    assert!(!run(&["init", dir]).status.success());
    assert_eq!(fs::read(manifest).unwrap(), bytes);
}

#[test]
fn pack_rejects_invalid_manifest_and_escaping_resources() {
    let fixture = FixtureDir::new();
    let dir = fixture.0.to_str().unwrap();
    let manifest = fixture.0.join("manifest.json");
    fs::write(
        &manifest,
        br#"{"version":1,"records":[{"id":"bad","path":"../outside"}]}"#,
    )
    .unwrap();
    let result = run(&["pack", dir]);
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(stderr(&result).contains("$.records[0].path"));

    fs::write(
        &manifest,
        br#"{"version":1,"records":[{"id":"bad","path":7}]}"#,
    )
    .unwrap();
    let result = run(&["pack", dir]);
    assert!(!result.status.success() && stderr(&result).contains("$.records[0].path"));
}

#[test]
fn dev_validates_port_before_launch_and_can_run_headlessly() {
    let refused = run(&["dev", "--port", "8742"]);
    assert!(!refused.status.success() && stderr(&refused).contains("reserved port 8742"));
    let headless = run(&["dev", "--headless", "--ticks", "4"]);
    assert!(headless.status.success(), "{}", stderr(&headless));
    assert_eq!(stdout(&headless), "previewed 4 ticks\n");
}

#[test]
fn ui_lab_renders_metal_showcase_png() {
    let fixture = FixtureDir::new();
    let out_png = fixture.0.join("ui_lab_test.png");
    let out_str = out_png.to_str().unwrap();
    let output = run(&["ui-lab", "--out", out_str, "--width", "640", "--height", "360"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("ui-lab wrote"));
    assert!(out_png.is_file());

    let bytes = fs::read(&out_png).unwrap();
    // PNG signature check + IHDR width/height bytes (big-endian u32 at offsets 16..24).
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert_eq!((w, h), (640, 360));
    assert!(bytes.len() > 20_000, "unexpectedly tiny PNG ({} bytes)", bytes.len());
}

#[test]
fn lookdev_renders_standard_and_debug_albedo_sheets() {
    let fixture = FixtureDir::new();
    let std_png = fixture.0.join("lookdev_std.png");
    let dbg_png = fixture.0.join("lookdev_albedo.png");

    let std_out = run(&["lookdev", "--out", std_png.to_str().unwrap()]);
    assert!(std_out.status.success(), "{}", stderr(&std_out));
    assert!(std_png.is_file());
    let std_bytes = fs::read(&std_png).unwrap();
    assert_eq!(&std_bytes[..8], b"\x89PNG\r\n\x1a\n");

    let dbg_out = run(&[
        "lookdev",
        "--debug-albedo",
        "--out",
        dbg_png.to_str().unwrap(),
    ]);
    assert!(dbg_out.status.success(), "{}", stderr(&dbg_out));
    assert!(
        stdout(&dbg_out).contains("albedo-calibration:"),
        "expected albedo calibration summary in stdout, got: {}",
        stdout(&dbg_out)
    );
    assert!(dbg_png.is_file());
    let dbg_bytes = fs::read(&dbg_png).unwrap();
    assert_eq!(&dbg_bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_ne!(std_bytes, dbg_bytes);
}
