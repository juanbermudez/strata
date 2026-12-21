#[path = "../src/cook/mod.rs"]
mod cook;

use bytemuck::Zeroable;
use cook::{
    bake_surface::bake_surface,
    emit::{install, CrashPoint, Product},
    identity::{build_key, product_id, BuildInputs},
    license::check_license_classes,
    lock::{verify_lock, CACHE, CANDIDATE, SHIPPING},
    pose_suite::{evaluate, Pose, Severity},
};
use glam::Vec3;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        Barrier,
    },
    time::SystemTime,
};
use strata_asset::*;
use strata_spec::assets::LicenseClass;

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("strata-cook-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
        let mut pending = vec![self.0.clone()];
        let mut files = BTreeMap::new();
        while let Some(path) = pending.pop() {
            let info = path.metadata().unwrap();
            let bytes = if info.is_dir() {
                pending.extend(
                    fs::read_dir(&path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            files.insert(path, (info.modified().unwrap(), bytes));
        }
        files
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn vertex(p: Vec3) -> Vertex44B {
    Vertex44B {
        position: p.to_array(),
        normal: p.normalize().to_array(),
        tangent: [32767, 0, 0, 32767],
        surface: [15, 27, 0, 0],
        uv: [0.; 2],
    }
}

fn sphere() -> Str2Mesh {
    let mut points = vec![Vec3::Y, Vec3::NEG_Y];
    let mut indices = Vec::new();
    for ring in 0..5 {
        let (radius, y) = ((ring + 1) as f32 * std::f32::consts::PI / 6.).sin_cos();
        for i in 0..16 {
            let angle = i as f32 * std::f32::consts::TAU / 16.;
            points.push(Vec3::new(radius * angle.cos(), y, radius * angle.sin()));
            let start = 2 + ring * 16;
            let (a, b) = (start + i, start + (i + 1) % 16);
            if ring == 0 {
                indices.extend([0, b, a]);
            } else {
                indices.extend([a - 16, b - 16, a, a, b - 16, b]);
            }
            if ring == 4 {
                indices.extend([1, a, b]);
            }
        }
    }
    let index_count = indices.len() as u32;
    Str2Mesh {
        kind: STR2_KIND_RIGID_MESH,
        lods: vec![LodRange48B {
            vertex_count: points.len() as u32,
            index_count,
            ..Zeroable::zeroed()
        }],
        vertices: points.into_iter().map(vertex).collect(),
        indices,
        materials: vec![MaterialRef48B {
            model: 1,
            ..Zeroable::zeroed()
        }],
        material_params: vec![OrganicMat256B::zeroed()],
        submeshes: vec![Submesh16B {
            index_count,
            ..Zeroable::zeroed()
        }],
        ..Default::default()
    }
}

fn product(value: u8) -> Product {
    let mut mesh = sphere();
    mesh.vertices[0].surface[0] = value;
    Product {
        asset_id: "surface_a".into(),
        bytes: Str2Writer::encode_mesh(&mesh).unwrap(),
        build_key_sha256: format!("{value:064x}"),
        target: "web-bc".into(),
        license_classes: vec![LicenseClass::Permissive],
    }
}

#[test]
fn framed_identity_covers_all_inputs_and_preserves_dependency_order() {
    let inputs = BuildInputs {
        profile: "dev".into(),
        sources: vec![("b".into(), [1; 32]), ("a".into(), [2; 32])],
        dependencies: vec![product_id("a", b"a"), product_id("b", b"b")],
        seed: 3,
        cooker_semver: "1.2.3".into(),
        encoder_flags: vec!["ab".into(), "c".into()],
        tool_digests: vec![[4; 32]],
        target: "web-bc".into(),
    };
    let key = build_key(&inputs);
    assert_eq!(key.len(), 64);
    let mut reordered = inputs.clone();
    reordered.sources.reverse();
    assert_eq!(key, build_key(&reordered));
    let changes: &[fn(&mut BuildInputs)] = &[
        |i| i.profile = "ship".into(),
        |i| i.sources[0].0.push('x'),
        |i| i.sources[1].1[31] += 1,
        |i| i.dependencies.reverse(),
        |i| i.dependencies.clear(),
        |i| i.seed += 1,
        |i| i.cooker_semver.push('0'),
        |i| i.encoder_flags = vec!["a".into(), "bc".into()],
        |i| i.tool_digests[0][0] += 1,
        |i| i.target.push('x'),
    ];
    for change in changes {
        let mut other = inputs.clone();
        change(&mut other);
        assert_ne!(key, build_key(&other));
    }
    assert_eq!(
        product_id("a", b"abc"),
        "a@ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn crash_boundaries_publish_only_complete_generations() {
    use CrashPoint::*;
    for point in [
        TempWritten,
        Validated,
        Hashed,
        BlobInstalled,
        GenerationChecked,
        LockStaged,
        LockPublished,
    ] {
        let dir = Project::new();
        let root = &dir.0;
        let candidate = root.join(CANDIDATE);
        let old = install(root, 0, vec![product(1)], None).unwrap();
        let original = fs::read(&candidate).unwrap();
        let new = product(2);
        let id = product_id(&new.asset_id, &new.bytes);
        let blob = root.join(CACHE).join(format!("{id}.str2"));
        let err = install(root, 1, vec![new], Some(point)).unwrap_err();
        assert!(err.to_string().contains(&format!("{point:?}")));
        assert_eq!(
            blob.exists(),
            matches!(
                point,
                BlobInstalled | GenerationChecked | LockStaged | LockPublished
            )
        );
        let observed = verify_lock(root, Path::new(CANDIDATE)).unwrap();
        if point == LockPublished {
            assert_eq!(observed.generation, 2);
            assert_eq!(observed.assets[0].product, id);
            assert_eq!(fs::read(blob).unwrap(), product(2).bytes);
        } else {
            assert_eq!(observed, old);
            assert_eq!(fs::read(candidate).unwrap(), original);
        }
        assert!(!root.join(SHIPPING).exists());
        assert!(!dir
            .snapshot()
            .keys()
            .any(|p| p.extension().is_some_and(|e| e == "tmp")));
    }
}

#[test]
fn invalid_blob_never_publishes_a_partial_batch() {
    let dir = Project::new();
    let mut bad = product(2);
    bad.asset_id = "surface_b".into();
    bad.bytes[0] ^= 1;
    let err = install(&dir.0, 0, vec![product(1), bad], None).unwrap_err();
    assert!(err.to_string().contains("ASSET_MAGIC"));
    assert!(!dir.0.join(CANDIDATE).exists());
}

#[test]
fn stale_generation_writes_nothing() {
    let dir = Project::new();
    install(&dir.0, 0, vec![product(1)], None).unwrap();
    let before = dir.snapshot();
    let err = install(&dir.0, 0, vec![product(2)], None).unwrap_err();
    assert!(err.to_string().contains("ASSET_LOCK_RACE"));
    assert_eq!(dir.snapshot(), before);
}

#[test]
fn concurrent_publishers_cannot_both_advance_one_generation() {
    let dir = Project::new();
    let barrier = Barrier::new(2);
    let root = &dir.0;
    let publish = |i| {
        let products = vec![product(i)];
        barrier.wait();
        install(root, 0, products, None)
    };
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| publish(1));
        let b = publish(2);
        (a.join().unwrap(), b)
    });
    let (Ok(winner), Err(error)) = (if a.is_ok() { (a, b) } else { (b, a) }) else {
        panic!("expected one publication and one race");
    };
    assert!(error.to_string().contains("ASSET_LOCK_RACE"));
    assert_eq!(winner, verify_lock(root, Path::new(CANDIDATE)).unwrap());
}

#[test]
fn verify_cli_is_read_only_on_success_missing_and_corrupt_data() {
    let dir = Project::new();
    let verify = || {
        Command::new(env!("CARGO_BIN_EXE_strata"))
            .current_dir(&dir.0)
            .args(["cook", "--verify-lock"])
            .output()
            .unwrap()
    };
    let before = dir.snapshot();
    assert!(!verify().status.success());
    assert_eq!(before, dir.snapshot());
    let lock = install(&dir.0, 0, vec![product(1)], None).unwrap();
    fs::rename(dir.0.join(CANDIDATE), dir.0.join(SHIPPING)).unwrap();
    let before = dir.snapshot();
    let output = verify();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(before, dir.snapshot());
    let path = dir
        .0
        .join(CACHE)
        .join(format!("{}.str2", lock.assets[0].product));
    fs::write(path, product(2).bytes).unwrap();
    let before = dir.snapshot();
    let output = verify();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("digest mismatch"));
    assert_eq!(before, dir.snapshot());
}

#[test]
fn license_firewall_and_manifest_cook() {
    use LicenseClass::*;
    let dir = Project::new();
    let root = &dir.0;
    fs::write(
        root.join("strata.assets.json"),
        r#"{"schema":"strata.assets.v2","assets":["surface_a"]}"#,
    )
    .unwrap();
    fs::write(root.join("surface_a.str2"), product(1).bytes).unwrap();
    let run = |profile| cook::run(&["--project", root.to_str().unwrap(), "--profile", profile]);
    for class in [Restricted, Unknown] {
        let classes = [Permissive, class];
        let warnings = check_license_classes("dev", &classes).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("ASSET_LICENSE_CLASS"));
        fs::write(
            root.join("surface_a.provenance.json"),
            serde_json::json!({
                "schema":"strata.provenance.v1", "asset_id":"surface_a","license_classes":classes
            })
            .to_string(),
        )
        .unwrap();
        let before = dir.snapshot();
        assert!(run("ship").unwrap_err().contains("ASSET_LICENSE_CLASS"));
        assert_eq!(before, dir.snapshot());
        run("dev").unwrap();
        let lock = verify_lock(root, Path::new(CANDIDATE)).unwrap();
        let entry = &lock.assets[0];
        assert_eq!(entry.license_classes, classes);
        let bytes = fs::read(root.join(CACHE).join(format!("{}.str2", entry.product))).unwrap();
        let mesh = read_str2(&bytes, ReadProfile::Web).unwrap();
        assert!(mesh
            .vertices
            .iter()
            .all(|v| v.surface[2] > 0 && v.surface[3] > 0));
    }
    assert!(check_license_classes("ship", &[Permissive, CopyleftTool])
        .unwrap()
        .is_empty());
}

#[test]
fn deterministic_curvature_and_thickness_on_sphere_and_box() {
    let mesh = sphere();
    let corners = (0..8)
        .map(|i| {
            let sign = |bit| if i & bit == 0 { -1. } else { 1. };
            vertex(Vec3::new(sign(1), sign(2), sign(4) * 0.5))
        })
        .collect();
    let faces = vec![
        0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6, 0, 1, 5, 0, 5, 4, 2, 6, 7, 2, 7, 3, 0, 4, 6, 0, 6, 2,
        1, 3, 7, 1, 7, 5,
    ];
    for (mut vertices, indices) in [(mesh.vertices, mesh.indices), (corners, faces)] {
        let mut repeat = vertices.clone();
        bake_surface(&mut vertices, &indices).unwrap();
        bake_surface(&mut repeat, &indices).unwrap();
        assert_eq!(vertices, repeat);
        for v in &vertices {
            assert_eq!(v.surface[..2], [15, 27]);
            assert!((2..255).contains(&v.surface[2]));
            assert!((1..255).contains(&v.surface[3]));
        }
        for lane in [2, 3] {
            assert!(vertices
                .iter()
                .any(|v| v.surface[lane] != vertices[0].surface[lane]));
        }
    }
}

#[test]
fn singular_sentinel_warns_and_all_singular_holds_with_local_indices() {
    let mesh = Str2Mesh {
        vertices: vec![vertex(Vec3::Y); 3],
        lods: vec![LodRange48B {
            vertex_start: 1,
            vertex_count: 2,
            ..Zeroable::zeroed()
        }],
        influence_words: 2,
        influences: vec![
            0,
            255,
            u32::from_le_bytes([0, 1, 0, 0]),
            u32::from_le_bytes([170, 85, 0, 0]),
            1,
            255,
        ],
        joints: vec![SkelJoint64B::zeroed(); 2],
        ..Default::default()
    };
    let singular = [0., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
    let reflected = [1., 0., 0., 0., 0., -2., 0., 0., 0., 0., 1., 0.];
    let poses = [
        Pose {
            name: "sentinel".into(),
            palette: vec![singular, reflected],
            morph_weights: vec![],
        },
        Pose {
            name: "collapsed".into(),
            palette: vec![singular; 2],
            morph_weights: vec![],
        },
    ];
    let diagnostics = evaluate(&mesh, &poses).unwrap();
    assert_eq!(diagnostics.len(), 3);
    assert_eq!(diagnostics[2].pose, "singular blend");
    assert_eq!(diagnostics[2].severity, Severity::Warning);
    assert_eq!(diagnostics[2].vertices, [0]);
    let warning = &diagnostics[0];
    assert_eq!(warning.code.code_str(), "RIG_SINGULAR_BLEND");
    assert_eq!(warning.severity, Severity::Warning);
    assert_eq!(warning.vertices, [0]);
    assert_eq!(warning.pose, "sentinel");
    assert_eq!(warning.lod, 0);
    let hold = &diagnostics[1];
    assert_eq!(hold.code.code_str(), "RIG_REST_FALLBACK");
    assert_eq!(hold.severity, Severity::Hold);
    assert_eq!(hold.vertices, [0, 1]);
}

#[test]
fn normal_dependencies_are_offline() {
    let tree = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--offline",
            "--locked",
            "-p",
            "strata-cli",
            "-e",
            "normal",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .output()
        .unwrap();
    assert!(
        tree.status.success(),
        "{}",
        String::from_utf8_lossy(&tree.stderr)
    );
    for name in String::from_utf8(tree.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().next())
    {
        assert!(
            !matches!(
                name,
                "reqwest" | "hyper" | "ureq" | "surf" | "isahc" | "curl"
            ),
            "network dependency {name}"
        );
    }
}
