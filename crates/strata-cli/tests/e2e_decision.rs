//! Run the ignored release test under the GPU lock.
//! The CLI imports JSON streams and cooks frozen STR2 inputs. Bridge them
//! here, keeping both the candidate and its independent analytic references
//! in a fresh project. The nested Metal executable uses the same Cargo build.

use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
use strata_asset::*;
use strata_render::geometry::MeshBuilder;

const IDS: [&str; 2] = ["subject_family_a", "subject_family_b"];

fn read(path: impl AsRef<Path>) -> Vec<u8> {
    fs::read(path).unwrap()
}
fn data(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&read(path)).unwrap()
}
fn write_json(path: impl AsRef<Path>, value: &Value) {
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

#[cfg(test)]
#[path = "../src/cook/mod.rs"]
pub mod cook;
#[cfg(test)]
pub mod strict {
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
}
#[cfg(test)]
#[path = "../src/lookdev/fixture.rs"]
pub mod fixture;
#[cfg(test)]
#[path = "../src/lookdev/geometry_checks.rs"]
pub mod geometry_checks;
#[cfg(test)]
#[path = "../src/lookdev/stress.rs"]
pub mod stress;

#[cfg(test)]
mod project {
    use super::*;
    use cook::lock::{CACHE, CANDIDATE, SHIPPING};
    use glam::{Mat4, Vec3};
    use sha2::{Digest, Sha256};
    use std::process::{Command, Output};
    use strata_spec::{assets::decode_asset_lock_v1, qa::*};

    fn sha(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }
    fn cli(root: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_strata"))
            .current_dir(root)
            .args(args)
            .output()
            .unwrap()
    }
    fn success(root: &Path, args: &[&str]) -> Vec<u8> {
        let result = cli(root, args);
        assert_eq!(
            result.status.code(),
            Some(0),
            "{args:?} in {}: {}",
            root.display(),
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    fn rig(m: &mut Str2Mesh) -> RigContract {
        for i in m.joints.len()..33 {
            let name = format!("link_{i}");
            m.joints.push(SkelJoint64B {
                parent: if i == 8 {
                    5
                } else if i == 9 {
                    6
                } else {
                    0
                },
                name_off: m.names.len() as u32,
                name_len: name.len() as u32,
                flags: 0,
                ..m.joints[7]
            });
            m.names.extend(name.bytes());
            m.inverse_binds.push(m.inverse_binds[0]);
            m.joint_bounds.push(m.joint_bounds[0]);
        }
        for (source, target) in [(5, 8), (6, 9)] {
            m.twist_links.push(TwistLink32B {
                source,
                target,
                axis_local: [0., 1., 0.],
                fraction: 0.5,
                pad: [0; 2],
            });
        }
        m.corrective_joints.push(CorrJoint32B {
            joint: 9,
            pad: [0; 3],
            center: [0., 0., 0., 1.],
        });
        m.corrective_drivers.push(CorrDriver32B {
            driver_id: 1,
            morph_target: 0,
            joint_start: 0,
            joint_count: 1,
            radius_rad: 0.8,
            gain: 0.8,
            wrinkle_zone: 0,
            flags: 0,
        });
        let mut hash = Sha256::new();
        let joint_names: Vec<_> = m
            .joints
            .iter()
            .map(|j| {
                let bytes = &m.names[j.name_off as usize..(j.name_off + j.name_len) as usize];
                hash.update(j.name_len.to_le_bytes());
                hash.update(bytes);
                String::from_utf8(bytes.to_vec()).unwrap()
            })
            .collect();
        let family_sha256 = RigContract::family_digest(&serde_json::to_vec(&joint_names).unwrap());
        m.rig_contract_ref = Some(RigContractRef64B {
            family_sha256,
            joint_names_sha256: hash.finalize().into(),
        });
        use JointRole::*;
        RigContract {
            family_sha256,
            joint_names,
            parents: m.joints.iter().map(|j| j.parent).collect(),
            roles: vec![
                (Head, 1),
                (EyelidUpperL, 2),
                (EyelidUpperR, 2),
                (EyelidLowerL, 3),
                (EyelidLowerR, 3),
                (Jaw, 4),
            ],
            uniform_scale: true,
            max_influences: 4,
        }
    }

    /// Encode the facial delta as a sparse accessor with an implicit zero base.
    /// Keep the material splits and GRM1 stream from the authoring sidecar.
    fn import(root: &Path, id: &str, m: &mut Str2Mesh, contract: &RigContract) {
        let mut bin = Vec::new();
        let mut views = Vec::new();
        let mut append = |bytes: &[u8]| {
            bin.resize(bin.len().next_multiple_of(4), 0u8);
            views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":bytes.len()}));
            bin.extend_from_slice(bytes);
        };
        let positions: Vec<_> = m.vertices.iter().map(|v| v.position).collect();
        let (lo, hi) = bounds(m);
        append(bytemuck::cast_slice(&positions));
        for lane in 0..2 {
            let words: Vec<_> = m.influences.iter().skip(lane).step_by(2).copied().collect();
            append(bytemuck::cast_slice(&words));
        }
        append(bytemuck::cast_slice(&m.indices));
        let binds: Vec<_> = m
            .inverse_binds
            .iter()
            .map(|b| {
                Mat4::from_cols(
                    b.rows[0].into(),
                    b.rows[1].into(),
                    b.rows[2].into(),
                    glam::Vec4::W,
                )
                .transpose()
                .to_cols_array()
            })
            .collect();
        append(bytemuck::cast_slice(&binds));
        let sparse: Vec<_> = m
            .spans
            .windows(2)
            .enumerate()
            .filter_map(|(i, w)| (w[0] != w[1]).then_some(i as u16))
            .collect();
        assert!(!sparse.is_empty() && sparse.len() < positions.len());
        append(bytemuck::cast_slice(&sparse));
        let scale = m.scales[0].pos_scale;
        append(bytemuck::cast_slice(&vec![scale; sparse.len()]));
        let mut nodes = vec![
            json!({"translation":[3,2,-1],"children":[1,2]}),
            json!({"mesh":0,"skin":0}),
        ];
        for (i, j) in m.joints.iter().enumerate() {
            let mut node = json!({"name":contract.joint_names[i],"translation":j.rest_t});
            let children: Vec<_> = m
                .joints
                .iter()
                .enumerate()
                .filter_map(|(k, c)| (c.parent == i as u32).then_some(k + 2))
                .collect();
            if !children.is_empty() {
                node["children"] = json!(children);
            }
            nodes.push(node);
        }
        let n = positions.len();
        let name = format!("{id}.gltf");
        let uri = format!("{id}.bin");
        let doc = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":nodes,
        "skins":[{"joints":(2..35).collect::<Vec<_>>(),"inverseBindMatrices":4}],
        "buffers":[{"uri":uri,"byteLength":bin.len()}],"bufferViews":views,
        "accessors":[
            {"bufferView":0,"componentType":5126,"type":"VEC3","count":n,"min":lo.to_array(),"max":hi.to_array()},
            {"bufferView":1,"componentType":5121,"type":"VEC4","count":n},
            {"bufferView":2,"componentType":5121,"normalized":true,"type":"VEC4","count":n},
            {"bufferView":3,"componentType":5125,"type":"SCALAR","count":m.indices.len()},
            {"bufferView":4,"componentType":5126,"type":"MAT4","count":33},
            {"componentType":5126,"type":"VEC3","count":n,"min":[0,0,0],"max":scale,"sparse":{"count":sparse.len(),"indices":{"bufferView":5,"componentType":5123},"values":{"bufferView":6}}}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2},"indices":3,"targets":[{"POSITION":5}]}]}]});
        fs::write(root.join(uri), bin).unwrap();
        write_json(root.join(&name), &doc);
        let scene: Value = serde_json::from_slice(&success(root, &["import", &name])).unwrap();
        let palette: Vec<[f32; 12]> =
            serde_json::from_value(scene["nodes"][1]["palette"].clone()).unwrap();
        assert_eq!(palette, stress::suite(m)[0].palette);
        assert_eq!(scene["nodes"][1]["global"][12], 3.0);
        let primitive = &scene["meshes"][0][0];
        let vertices = primitive["vertices"].as_array().unwrap();
        assert_eq!(vertices.len(), n);
        m.influences.clear();
        for (dest, v) in m.vertices.iter_mut().zip(vertices) {
            dest.position = serde_json::from_value(v["position"].clone()).unwrap();
            let inf = &v["influence"];
            let weights: [f32; 4] = serde_json::from_value(inf["weights"].clone()).unwrap();
            m.influences.extend([
                u32::from_le_bytes(serde_json::from_value(inf["joints"].clone()).unwrap()),
                u32::from_le_bytes(weights.map(|w| (w * 255.).round() as u8)),
            ]);
        }
        m.indices = serde_json::from_value(primitive["indices"].clone()).unwrap();
        m.spans = serde_json::from_value(primitive["spans"].clone()).unwrap();
        m.deltas = primitive["deltas"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                assert_eq!(d["target"], 0);
                let pos: [f32; 3] = serde_json::from_value(d["position"].clone()).unwrap();
                assert_eq!(pos, scale);
                MorphDelta16B {
                    id_dpx: 0,
                    dpy_dpz: (pos[1] / scale[1] * 32767.).round() as u32,
                    dnx_dny: 0,
                    dnz_reserved: 0,
                }
            })
            .collect();
        assert_eq!(m.deltas.len(), sparse.len());
    }

    fn bounds(m: &Str2Mesh) -> (Vec3, Vec3) {
        m.vertices
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), v| {
                let p = Vec3::from(v.position);
                (lo.min(p), hi.max(p))
            })
    }

    /// Analytic ellipsoids, independent of the cooked triangle raster and GPU captures.
    fn references(root: &Path, m: &Str2Mesh) {
        let (lo, hi) = bounds(m);
        let center = (hi + lo) * 0.5;
        let span = (hi - lo).max_element() * 1.17;
        let forms = fixture::forms();
        write_json(
            root.join("approved.json"),
            &json!({"canopy_green_excess_median":0.0,"motion_compensated_shimmer":0.025}),
        );
        for (file, step) in [("turnaround.png", 4), ("golden.png", 1)] {
            image::GrayImage::from_fn(768, 768, |x, y| {
                let axis =
                    [Vec3::X, -Vec3::Z, -Vec3::X, Vec3::Z][(x / 384 + 2 * (y / 384)) as usize];
                let coord = |v: u32| {
                    (((v % 384 / step * step) as f32 + step as f32 * 0.5) / 384. - 0.5) * span
                };
                let inside = forms.iter().any(|f| {
                    let offset = f.center - center;
                    let dx = (coord(x) - offset.dot(axis)) / f.radius.dot(axis);
                    let dy = (coord(y) + offset.y) / f.radius.y;
                    dx * dx + dy * dy <= 1.
                });
                image::Luma([if inside { 255 } else { 0 }])
            })
            .save(root.join(file))
            .unwrap();
        }
    }

    /// Subdivision retains the previous level's vertex prefix. Keep the facial
    /// strips and cards intact and use the coarser topology for every ellipsoid.
    fn coarse(m: &mut Str2Mesh) {
        let parts = m.submeshes.clone();
        let ellipsoids = fixture::forms().len();
        for (level, subdivisions, world_error_m) in [(1, 1, 0.02), (2, 0, 0.05)] {
            let mut sphere = MeshBuilder::default();
            sphere.add_icosphere(1., subdivisions);
            let mut low = LodRange48B {
                vertex_start: m.vertices.len() as u32,
                index_start: m.indices.len() as u32,
                span_start: m.spans.len() as u32,
                world_error_m,
                groom_count: m.groom.len() as u32,
                flags: LOD_FLAG_GROOM,
                ..bytemuck::Zeroable::zeroed()
            };
            for (i, part) in parts.iter().enumerate() {
                let start = part.index_start as usize;
                let idx = &m.indices[start..start + part.index_count as usize];
                let base = *idx.iter().min().unwrap() as usize;
                let (count, local) = if i < ellipsoids {
                    (sphere.vertices.len(), sphere.indices.clone())
                } else {
                    (
                        *idx.iter().max().unwrap() as usize + 1 - base,
                        idx.iter().map(|j| j - base as u32).collect(),
                    )
                };
                m.vertices.extend_from_within(base..base + count);
                m.influences
                    .extend_from_within(2 * base..2 * (base + count));
                m.submeshes.push(Submesh16B {
                    lod: level,
                    index_start: m.indices.len() as u32,
                    index_count: local.len() as u32,
                    material_slot: part.material_slot,
                });
                m.indices.extend(local.iter().map(|i| low.vertex_count + i));
                low.vertex_count += count as u32;
                low.index_count += local.len() as u32;
            }
            m.lods.push(low);
        }
    }

    fn textures(root: &Path, albedo: &[u8]) -> (Value, [u8; 32]) {
        use cook::{
            budget::{AssetCostBreakdown, Wrap},
            textures::*,
        };
        use strata_render::{
            quality::QualityPreset::*,
            texture::{ktx2::parse_ktx2_header, TextureVariant::*},
        };
        let pixels: Vec<_> = (0..64 * 64)
            .flat_map(|i| {
                [
                    180u8,
                    138,
                    96,
                    if (8..56).contains(&(i % 64)) { 255 } else { 0 },
                ]
            })
            .collect();
        let src = TextureSource {
            width: 64,
            height: 64,
            pixels: Pixels::Rgba8(&pixels),
            role: TextureRole::CardAtlas {
                min_strip_width: 64,
            },
            srgb: true,
            wrap: [Wrap::ClampToEdge; 2],
        };
        let mut costs = json!({});
        let mut digest = None;
        for variant in [Bc, Astc, Raw256] {
            let file = cook_texture(&src, variant, 64).unwrap();
            let header = parse_ktx2_header(&file).unwrap();
            assert_eq!(header.width >> (header.mip_levels - 1), 8);
            let cost = AssetCostBreakdown::from_headers([albedo, &file]).unwrap();
            let smooth = cost.check(Smooth).unwrap();
            let high = cost.check(High).unwrap();
            assert!(smooth <= 48 << 20 && high <= 192 << 20);
            costs[format!("{variant:?}")] = json!({"resident_bytes":high,"smooth_bytes":smooth,"card_mips":header.mip_levels,"card_sha256":sha(&file)});
            if variant == Raw256 {
                fs::write(root.join("cards.ktx2"), &file).unwrap();
                digest = Some(Sha256::digest(&file).into());
            }
        }
        (costs, digest.unwrap())
    }

    fn drive(m: &Str2Mesh, angle: f32) -> f32 {
        use strata_anim::*;
        use strata_core::{Quat, Vec3};
        let rest = vec![JointTransform::IDENTITY; m.joints.len()];
        let mut pose = rest.clone();
        pose[6].rotation = Quat::from_axis_angle(Vec3::new(0., 1., 0.), angle);
        let links: Vec<_> = m
            .twist_links
            .iter()
            .map(|t| TwistLink {
                source: JointId(t.source as u16),
                target: JointId(t.target as u16),
                axis_local: Vec3::new(t.axis_local[0], t.axis_local[1], t.axis_local[2]),
                fraction: t.fraction,
            })
            .collect();
        apply_twist_links(&links, &rest, &mut pose);
        assert_ne!(pose[9].rotation, Quat::IDENTITY);
        let mut weights = MorphWeights::with_target_count(m.scales.len());
        let d = m.corrective_drivers[0];
        let joint = m.corrective_joints[d.joint_start as usize];
        let [x, y, z, w] = joint.center;
        let driver = CorrectiveDriver {
            id: d.driver_id,
            joints: vec![(JointId(joint.joint as u16), Quat::new(x, y, z, w))],
            radius_rad: d.radius_rad,
            target: d.morph_target as u16,
            gain: d.gain,
            wrinkle_zone: Some(d.wrinkle_zone as u8),
        };
        let rotations: Vec<_> = pose.iter().map(|j| j.rotation).collect();
        evaluate_correctives(&[driver], &rotations, &mut weights, &mut [0.; 4]);
        assert!(weights.0[0] > 0. && weights.0[0] < d.gain);
        weights.0[0]
    }

    pub fn prepare(root: &Path) -> Value {
        let (bytes, albedo) = fixture::cook().unwrap();
        let (costs, digest) = textures(root, &albedo);
        let mut base = read_str2(&bytes, ReadProfile::Web).unwrap();
        base.materials.last_mut().unwrap().texset_sha256 = digest;
        let contract = rig(&mut base);
        references(root, &base);
        write_json(
            root.join("strata.assets.json"),
            &json!({"schema":"strata.assets.v2","assets":IDS}),
        );
        for (family, id) in IDS.into_iter().enumerate() {
            let mut m = base.clone();
            if family == 1 {
                for v in &mut m.vertices {
                    v.position[0] *= 1.12;
                    v.position[2] *= 0.94;
                }
            }
            import(root, id, &mut m, &contract);
            coarse(&mut m);
            let poses: Vec<_> = stress::suite(&m)
                .iter()
                .map(|p| json!({"name":p.name,"palette":p.palette,"morph_weights":p.morph_weights}))
                .collect();
            write_json(root.join(format!("{id}.poses.json")), &json!(poses));
            write_json(
                root.join(format!("{id}.provenance.json")),
                &json!({"schema":"strata.provenance.v1","asset_id":id,"license_classes":["permissive"]}),
            );
            fs::write(
                root.join(format!("{id}.str2")),
                Str2Writer::encode_mesh(&m).unwrap(),
            )
            .unwrap();
            fs::write(root.join(format!("{id}.albedo.raw256.ktx2")), &albedo).unwrap();
        }
        success(root, &["cook", "--project", ".", "--target", "all"]);
        success(
            root,
            &["cook", "--project", ".", "--verify-lock", CANDIDATE],
        );
        let candidate = decode_asset_lock_v1(CANDIDATE, &read(root.join(CANDIDATE))).unwrap();
        assert_eq!(candidate.assets.len(), 2);
        assert!(!root.join(SHIPPING).exists());
        let mut products = json!({});
        for (family, id) in IDS.into_iter().enumerate() {
            let entry = candidate.assets.iter().find(|e| e.asset_id == id).unwrap();
            let path = format!("{CACHE}/{}.str2", entry.product);
            let bytes = read(root.join(&path));
            let hash = sha(&bytes);
            assert_eq!(entry.product, format!("{id}@{hash}"));
            assert_eq!(entry.target, "all");
            let mut unaligned = vec![0];
            unaligned.extend(bytes);
            assert_ne!(unaligned[1..].as_ptr() as usize % 4, 0);
            let m = read_str2(&unaligned[1..], ReadProfile::Web).unwrap();
            contract.verify(&m).unwrap();
            assert_eq!(m.joints.len(), 33);
            assert!(m
                .influences
                .chunks_exact(2)
                .any(|i| i[1].to_le_bytes() == [170, 85, 0, 0]));
            assert!(
                !m.groom.is_empty()
                    && m.deltas
                        .iter()
                        .any(|d| d.id_dpx & 65535 == 0 && d.dpy_dpz != 0)
            );
            let weight = drive(&m, [0.4, 1.1][family]);
            products[id] = json!({"path":path,"sha256":hash,"weight":weight,"vertices":m.vertices.len(),"build_key":entry.build_key_sha256});
        }
        assert_ne!(products[IDS[0]]["sha256"], products[IDS[1]]["sha256"]);
        write_json(root.join("products.json"), &products);
        json!({"products":products,"textures":costs})
    }

    pub fn qa(root: &Path, out: &Path) -> Value {
        success(
            root,
            &[
                "lookdev",
                "--gate-strict",
                "--asset",
                IDS[0],
                "--out",
                "lookdev",
                "--project",
                ".",
                "--ref",
                ".",
            ],
        );
        let sheet_dir = root.join("lookdev");
        let bytes = read(sheet_dir.join("qa_receipt.json"));
        let receipt = decode_qa_receipt_v1("qa_receipt.json", &bytes).unwrap();
        let details = data(sheet_dir.join("lookdev_details.json"));
        assert_eq!(details["synthetic"], false);
        assert_eq!(details["timer_source"], "GpuBoundary");
        assert!(details["singular_blend_vertices"].as_u64().unwrap() > 0);
        let expected = &data(root.join("products.json"))[IDS[0]];
        assert_eq!(expected["sha256"], receipt.product_sha256);
        assert_eq!(expected["build_key"], receipt.build_key_sha256);
        assert_eq!(receipt.backend, "metal");
        assert_eq!(receipt.tier1_numeric.status, QaStatusV1::Pass);
        assert!(receipt.tier1_numeric.gpu_vs_cpu_max_err_mm_per_m <= 0.05);
        assert_eq!(receipt.sheet_digests_sha256.len(), 4);
        for (key, digest) in &receipt.sheet_digests_sha256 {
            let file = format!("{key}.png");
            let png = read(sheet_dir.join(&file));
            assert_eq!(&sha(&png), digest);
            let img = image::load_from_memory(&png).unwrap().into_rgba8();
            assert!(img.pixels().any(|p| p != img.get_pixel(0, 0)));
            fs::write(out.join(file), png).unwrap();
        }
        let recipe = "subject_family_a.poses.json";
        let verdict = VlmVerdictV1 {
            schema: "strata.vlm_verdict.v1".into(),
            product_sha256: receipt.product_sha256,
            recipe_sha256: sha(&read(root.join(recipe))),
            reference_sha256: sha(&read(root.join("golden.png"))),
            sheet_digests_sha256: receipt.sheet_digests_sha256,
            scores: VlmScoresV1 {
                proportions: 4.,
                deformation: 4.,
                materials_groom: 4.,
                delighting: 4.,
                reference_match: 4.,
            },
            unresolved_majors: 0,
            repair_iteration: 0,
        };
        fs::write(
            root.join("verdict.json"),
            encode_vlm_verdict_v1(&verdict).unwrap(),
        )
        .unwrap();
        let args = [
            "qa-gate",
            "--project",
            ".",
            "--receipt",
            "lookdev/qa_receipt.json",
            "--verdict",
            "verdict.json",
            "--recipe",
            recipe,
            "--reference",
            "golden.png",
            "--sheets-dir",
            "lookdev",
            "--promote",
        ];
        success(root, &args);
        let shipping = read(root.join(SHIPPING));
        let mut expected = decode_asset_lock_v1(CANDIDATE, &read(root.join(CANDIDATE))).unwrap();
        expected
            .assets
            .iter_mut()
            .find(|e| e.asset_id == IDS[0])
            .unwrap()
            .qa_receipt_sha256 = Some(sha(&bytes));
        assert_eq!(decode_asset_lock_v1(SHIPPING, &shipping).unwrap(), expected);
        assert!(fs::read_dir(root).unwrap().all(|file| !file
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".qa-gate-")));
        let file = sheet_dir.join("portrait_closeup.png");
        let mut modified = read(&file);
        modified[32] ^= 1;
        fs::write(&file, modified).unwrap();
        let rejected = cli(root, &args);
        let error = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            !rejected.status.success()
                && error.contains("ASSET_DIGEST")
                && error.contains("portrait_closeup.png"),
            "{error}"
        );
        assert_eq!(read(root.join(SHIPPING)), shipping);
        for file in ["qa_receipt.json", "lookdev_details.json"] {
            fs::copy(sheet_dir.join(file), out.join(file)).unwrap();
        }
        for file in [
            CANDIDATE,
            SHIPPING,
            "verdict.json",
            recipe,
            "golden.png",
            "approved.json",
            "turnaround.png",
        ] {
            fs::copy(root.join(file), out.join(file)).unwrap();
        }
        json!({"qa_receipt_sha256":sha(&bytes),"tier1":receipt.tier1_numeric,"verdict":"synthetic test scores","tamper_rejection":error})
    }

    pub fn action() -> Value {
        use strata_ui::{fate::UiFateLog, UiNodeId};
        use strata_world::{
            scene::{EntityRecord, UiNodeDoc},
            ui_fate_adapter::*,
            InputFate, SceneDoc, TickInputs, World,
        };
        let mut scene = SceneDoc::new("ui");
        scene.actions.push("activate".into());
        let mut record = EntityRecord::default();
        record.components.ui = Some(UiNodeDoc {
            node_id: "tile".into(),
            rect_px: [0, 0, 256, 256],
            z_layer: 4,
            visible: true,
            modal: false,
            captures: scene.actions.clone(),
        });
        scene.entities.insert("control".into(), record);
        let mut world = World::from_scene(&scene).unwrap();
        let mut log = UiFateLog::default();
        let mut inputs = TickInputs::new();
        let mut dedup = UiEdgeDeduplicator::default();
        for source in [UiEdgeSource::Pointer, UiEdgeSource::ScreenReader] {
            let ordinal = emit_single_ui_edge(
                UiActivationEdge {
                    control_id: UiNodeId(9),
                    layer: 4,
                    tick: 0,
                    source,
                    action: UiActivation::Activate(0),
                },
                &mut inputs,
                &mut log,
                &mut dedup,
            );
            assert_eq!(ordinal, (source == UiEdgeSource::Pointer).then_some(0));
        }
        let report = world.step(&inputs).unwrap();
        assert_eq!(report.fates.len(), 1);
        assert_eq!(log.fate_ordinals(), [(UiNodeId(9), 0)]);
        let f = &report.fates[log.fate_ordinals()[0].1 as usize];
        assert_eq!((f.tick, f.seq, f.action, f.pressed), (0, 0, 0, true));
        let expected = InputFate::ConsumedByUi {
            ui_entity: world.entity_by_key("control").unwrap(),
            layer: 4,
        };
        assert_eq!(f.fate, expected);
        let wire = f.fate.to_bytes();
        assert_eq!(wire.len(), 12);
        assert_eq!(InputFate::from_bytes(wire), Some(expected));
        json!({"ordinal":log.fate_ordinals()[0].1,"wire":wire})
    }
}

#[test]
#[ignore]
fn e2e_decision_spec_org_55() {
    let root = std::env::temp_dir().join(format!("strata-e2e-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let out = std::env::var_os("STRATA_E2E_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("audit"));
    fs::create_dir_all(&out).unwrap();
    eprintln!("project {} audit {}", root.display(), out.display());
    let mut receipt = project::prepare(&root);
    receipt["action"] = project::action();
    receipt["promotion"] = project::qa(&root, &out);
    let exe = metal_executable(&root);
    let status = std::process::Command::new(exe)
        .arg(&root)
        .arg(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "Metal witness failed in {}",
        root.display()
    );
    let gpu = data(root.join("gpu.json"));
    receipt["gpu"] = gpu;
    write_json(out.join("e2e_receipt.json"), &receipt);
    eprintln!("{} {}", out.display(), receipt["gpu"]["metrics"]);
    for (name, row) in receipt["gpu"]["metrics"].as_object().unwrap() {
        let limit = row["cap"].as_f64().unwrap();
        let max = row["max"].as_f64().unwrap();
        assert!(
            max <= limit,
            "{name} exceeded budget: {max} > {limit}, {row}"
        );
    }
    if !out.starts_with(&root) {
        fs::remove_dir_all(root).unwrap();
    }
}

/// The CLI does not expose wgpu or pollster. Link the pass harness against
/// the exact rlibs Cargo already built for this test, including the renderer's
/// own transitive dependencies. Never pick the newest file in a warm target.
#[cfg(test)]
fn metal_executable(root: &Path) -> PathBuf {
    use std::process::Command;
    let exe = std::env::current_exe().unwrap();
    let deps = exe.parent().unwrap();
    let fingerprints = deps.parent().unwrap().join(".fingerprint");
    let (_, hash) = exe
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .rsplit_once('-')
        .unwrap();
    let test = data(fingerprints.join(format!(
        "strata-cli-{hash}/test-integration-test-e2e_decision.json"
    )));
    let dirs: Vec<_> = fs::read_dir(&fingerprints)
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    let resolve = |manifest: &Value, name: &str| {
        let dep = manifest["deps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v[1] == name)
            .unwrap();
        let fingerprint = format!("{:016x}", dep[3].as_u64().unwrap().swap_bytes());
        let normalized = name.replace('_', "-");
        let lib = format!("lib-{name}");
        dirs.iter()
            .filter_map(|dir| {
                let (package, hash) = dir.rsplit_once('-')?;
                if package != name && package != normalized {
                    return None;
                }
                let path = fingerprints.join(dir).join(&lib);
                let rlib = deps.join(format!("lib{name}-{hash}.rlib"));
                (fs::read_to_string(&path).ok().as_deref() == Some(&fingerprint) && rlib.is_file())
                    .then_some((path.with_extension("json"), rlib))
            })
            .next()
            .unwrap_or_else(|| panic!("no matching {name} rlib for {}", exe.display()))
    };
    let renderer = data(resolve(&test, "strata_render").0);
    let output = root.join("metal");
    let mut cmd = Command::new("rustc");
    cmd.args(["--edition=2021", "-O", "-Dwarnings", "-L"])
        .arg(format!("dependency={}", deps.display()));
    for name in [
        "strata_render",
        "strata_ui",
        "strata_asset",
        "strata_world",
        "serde_json",
        "bytemuck",
        "glam",
        "image",
        "wgpu",
        "pollster",
    ] {
        let source = if matches!(name, "wgpu" | "pollster") {
            &renderer
        } else {
            &test
        };
        cmd.arg("--extern")
            .arg(format!("{name}={}", resolve(source, name).1.display()));
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e_decision.rs");
    assert!(cmd
        .arg(source)
        .arg("-o")
        .arg(&output)
        .status()
        .unwrap()
        .success());
    output
}

#[cfg(not(test))]
fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    metal::execute(&args[0], &args[1]);
}

#[cfg(not(test))]
mod metal {
    use super::*;
    use glam::{Mat4, Vec3};
    use strata_render::{
        deform::*,
        fnv1a64,
        organic::{luts::*, material::*, pipelines::*, *},
        portrait::*,
        shading::{self, AUX, DEPTH, HDR},
        texture::*,
        ui_scene::*,
        FrameSpikeRing, GpuTimestampRing, TimerSource,
    };
    use strata_ui::{chart::*, scene::*, UiRect, UiScene};
    use strata_world::wetness::*;
    use wgpu::{
        self as g, util::DeviceExt, BindingResource as Resource, BufferUsages as U,
        TextureFormat as F, TextureUsages as T,
    };

    const SIZE: [u32; 2] = [2560, 1440];
    const OUTPUT: F = F::Rgba8UnormSrgb;
    const WARM: usize = 120;
    const FRAMES: usize = 1000;
    const BATCH: usize = 16;
    const PASSES: [&str; 9] = [
        "deform",
        "shadow",
        "depth",
        "organic",
        "post",
        "portrait_depth",
        "portrait_color",
        "portrait_tonemap",
        "dashboard",
    ];
    const QUERIES: u32 = PASSES.len() as u32 * 2;
    const BYTES: u64 = BATCH as u64 * QUERIES as u64 * 8;

    fn dashboard() -> (UiScene, Value) {
        let mut scene = UiScene::empty();
        let ticks: Vec<i64> = (0..25_000).collect();
        let mut counts = Vec::new();
        for channel in 0..5 {
            let mut samples: Vec<_> = ticks
                .iter()
                .map(|&t| {
                    let x = t as f32;
                    (x * 0.002 + channel as f32).sin() * 50.
                        + (x * 0.101).cos() * 14.
                        + (x * 0.38).sin() * 4.
                })
                .collect();
            if channel == 4 {
                samples[11011] = f32::NAN;
                samples[12345] = 100.;
            }
            let mut pts = vec![];
            let stat = reduce(
                &SeriesView {
                    ticks: &ticks,
                    values: &samples,
                    valid: None,
                    unit: Unit::Scalar,
                    origin: 0,
                },
                [0, 25000],
                100,
                Reduction::ExtremaRuns,
                &mut pts,
            );
            if channel == 4 {
                assert_eq!((stat.runs, stat.invalid_samples), (2, 1));
                assert!(pts.contains(&[12345., 100.]));
                assert!(pts
                    .windows(3)
                    .any(|w| w[0][0] < 11011. && w[1][0].is_nan() && w[2][0] > 11011.));
            } else {
                assert_eq!((stat.runs, stat.invalid_samples), (1, 0));
                assert!((1..=400).contains(&stat.segments));
            }
            let y = 48. + channel as f32 * 265.;
            let rect_px = UiRect::new(32., y, 500., 222.);
            scene.nodes.push(UiSceneNode {
                rect_px,
                fill_rgba: [0.01, 0.03, 0.06, 0.95],
                ..Default::default()
            });
            let segments: Vec<_> = pts
                .windows(2)
                .filter(|w| w[0][0].is_finite() && w[1][0].is_finite())
                .map(|w| {
                    [
                        32. + w[0][0] / 50.,
                        y + 111. - w[0][1],
                        32. + w[1][0] / 50.,
                        y + 111. - w[1][1],
                    ]
                })
                .collect();
            assert_eq!(segments.len(), stat.segments as usize);
            counts.push(segments.len());
            scene.charts.push(UiChartSlot {
                rect_px,
                segments,
                layer: 1,
                colors: vec![[0.3, 0.7, 1., 1.]],
                ..Default::default()
            });
        }
        scene.nodes.push(UiSceneNode {
            kind: UiNodeKind::Heatmap,
            rect_px: UiRect::new(2240., 1050., 256., 256.),
            fill_rgba: [1.; 4],
            ..Default::default()
        });
        scene.portraits.push(UiPortraitSlot {
            edge_px: 256,
            tile: 0,
            rect_px: UiRect::new(2240., 60., 256., 256.),
            ..Default::default()
        });
        (
            scene,
            json!({"segments":counts,"continuous_samples":ticks.len()*4,"gap_tick":11011,"spike_tick":12345}),
        )
    }

    fn buffer<V: bytemuck::Pod>(d: &g::Device, usage: U, items: &[V]) -> g::Buffer {
        d.create_buffer_init(&g::util::BufferInitDescriptor {
            label: None,
            usage,
            contents: bytemuck::cast_slice(items),
        })
    }
    fn bind(d: &g::Device, layout: &g::BindGroupLayout, items: &[Resource<'_>]) -> g::BindGroup {
        let entries: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, r)| g::BindGroupEntry {
                binding: i as u32,
                resource: r.clone(),
            })
            .collect();
        d.create_bind_group(&g::BindGroupDescriptor {
            layout,
            label: None,
            entries: &entries,
        })
    }
    fn texture(
        [width, height]: [u32; 2],
        format: F,
        usage: T,
        sample_count: u32,
    ) -> g::TextureDescriptor<'static> {
        g::TextureDescriptor {
            label: None,
            size: g::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            format,
            usage,
            sample_count,
            mip_level_count: 1,
            dimension: g::TextureDimension::D2,
            view_formats: &[],
        }
    }
    fn view(t: &g::Texture) -> g::TextureView {
        t.create_view(&Default::default())
    }

    struct Family {
        mesh: Str2Mesh,
        weight: f32,
        indices: g::Buffer,
        groom: g::Buffer,
        ranges: [Vec<(usize, std::ops::Range<u32>)>; 3],
    }

    impl Family {
        fn load(d: &g::Device, root: &Path, id: &str) -> Self {
            let products = data(root.join("products.json"));
            let info = &products[id];
            let mesh = read_str2(
                &read(root.join(info["path"].as_str().unwrap())),
                ReadProfile::Web,
            )
            .unwrap();
            let weight = info["weight"].as_f64().unwrap() as f32;
            let mut grouped = vec![];
            let ranges = std::array::from_fn(|lod| {
                (0..mesh.materials.len())
                    .map(|slot| {
                        let start = grouped.len() as u32;
                        for part in mesh
                            .submeshes
                            .iter()
                            .filter(|p| p.lod == lod as u32 && p.material_slot == slot as u32)
                        {
                            grouped.extend_from_slice(
                                &mesh.indices[part.index_start as usize
                                    ..(part.index_start + part.index_count) as usize],
                            );
                        }
                        assert!(grouped.len() > start as usize);
                        (slot, start..grouped.len() as u32)
                    })
                    .collect()
            });
            let indices = buffer(d, U::INDEX, &grouped);
            let mut padded = vec![mesh.groom[0]; mesh.vertices.len()];
            for lod in &mesh.lods {
                let end = (lod.vertex_start + lod.vertex_count) as usize;
                padded[end - mesh.groom.len()..end].copy_from_slice(&mesh.groom);
            }
            let groom = buffer(d, U::VERTEX, &padded);
            Self {
                mesh,
                weight,
                indices,
                groom,
                ranges,
            }
        }
    }

    fn crowd_palette(mesh: &Str2Mesh) -> Vec<[f32; 12]> {
        let bind = &mesh.inverse_binds[1];
        let inverse_bind = Mat4::from_cols(
            bind.rows[0].into(),
            bind.rows[1].into(),
            bind.rows[2].into(),
            glam::Vec4::W,
        )
        .transpose();
        let pivot = inverse_bind.inverse().transform_point3(Vec3::ZERO);
        let posed = Mat4::from_translation(pivot)
            * Mat4::from_rotation_y(0.05)
            * Mat4::from_translation(-pivot);
        let neck = posed.transpose().to_cols_array()[..12].try_into().unwrap();
        let identity = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
        let mut palette = Vec::with_capacity(mesh.joints.len());
        for (i, joint) in mesh.joints.iter().enumerate() {
            palette.push(if i == 1 {
                neck
            } else if joint.parent == NO_PARENT {
                identity
            } else {
                palette[joint.parent as usize]
            });
        }
        palette
    }

    struct Crowd {
        arena: DeformArena,
        compute: DeformPipeline,
        prepared: PreparedDeform,
        subjects: Vec<(usize, usize, u32)>,
        pages: Value,
    }

    impl Crowd {
        fn new(d: &g::Device, families: &[Family; 2]) -> Self {
            let mut arena = DeformArena::new(d, DeformQuality::High);
            let compute = DeformPipeline::new(d);
            let mut src = vec![];
            let mut influences = vec![];
            let mut blob = vec![];
            let mut pal = vec![[0f32; 4]];
            let mut batches = vec![];
            let mut jobs = vec![];
            let mut subjects = vec![(0, 0, 0); 55];
            let mut pages = vec![];
            for (f, family) in families.iter().enumerate() {
                let mesh = &family.mesh;
                let palette = crowd_palette(mesh);
                let vertex = src.len() as u32;
                src.extend_from_slice(&mesh.vertices);
                influences.extend_from_slice(&mesh.influences);
                let spans = blob.len() as u32;
                blob.extend_from_slice(&mesh.spans);
                let delta = blob.len() as u32;
                blob.extend_from_slice(bytemuck::cast_slice::<_, u32>(&mesh.deltas));
                let scales = blob.len() as u32;
                blob.extend_from_slice(bytemuck::cast_slice::<_, u32>(&mesh.scales));
                for (level, subjects_in_lod) in [0..15, 15..35, 35..55].into_iter().enumerate() {
                    let lod = &mesh.lods[level];
                    let first = jobs.len() as u32;
                    let start = vertex + lod.vertex_start;
                    for i in subjects_in_lod {
                        if i % 2 != f {
                            continue;
                        }
                        let DeformAllocation::Ready(slot) =
                            arena.allocate(i as u64, level as u8, lod.vertex_count, None)
                        else {
                            panic!("arena exhausted at {i}")
                        };
                        let palette_row_base = pal.len() as u32;
                        pal.extend_from_slice(bytemuck::cast_slice(&palette));
                        let weight_vec4_base = pal.len() as u32;
                        pal.push([family.weight, 0., 0., 0.]);
                        if i < 2 {
                            pages.push(json!({"family":IDS[f],"palette_row_base":palette_row_base,"weight_vec4_base":weight_vec4_base}));
                        }
                        assert!(palette_row_base > 0 && weight_vec4_base > palette_row_base);
                        jobs.push(SkinJob16B {
                            dst_vertex_base: slot.dst_vertex_base,
                            palette_row_base,
                            weight_vec4_base,
                            flags: if level == 0 { SKIN_JOB_FLAG_MORPHS } else { 0 },
                        });
                        subjects[i] = (f, level, slot.dst_vertex_base);
                    }
                    batches.push(DeformBatch {
                        uniform: SkinBatch48 {
                            u0: [first, lod.vertex_count, lod.morph_vertex_count, start],
                            u1: [start * 2, spans, delta, scales],
                            u2: [
                                mesh.scales.len() as u32,
                                mesh.joints.len() as u32,
                                lod.delta_count,
                                0,
                            ],
                        },
                        jobs_in_batch: jobs.len() as u32 - first,
                    });
                }
            }
            assert_eq!(jobs.len(), subjects.len());
            let prepared = compute
                .prepare(
                    d,
                    DeformBuffers {
                        jobs: &buffer(d, U::STORAGE, &jobs),
                        src: &buffer(d, U::STORAGE, &src),
                        influences: &buffer(d, U::STORAGE, &influences),
                        morph_blob: &buffer(d, U::STORAGE, &blob),
                        pal_weights: &buffer(d, U::STORAGE, &pal),
                    },
                    &arena,
                    &batches,
                )
                .unwrap();
            Self {
                arena,
                compute,
                prepared,
                subjects,
                pages: json!(pages),
            }
        }

        fn verify(&self, d: &g::Device, q: &g::Queue, families: &[Family; 2]) -> f32 {
            let mut encoder = d.create_command_encoder(&Default::default());
            assert_eq!(
                self.compute
                    .encode_pass0(&mut encoder, Some(&self.prepared), None),
                6
            );
            q.submit([encoder.finish()]);

            let mut max_mm_m = 0f32;
            for (i, family) in families.iter().enumerate() {
                let mesh = &family.mesh;
                let mut cpu = Vec::new();
                let palette = crowd_palette(mesh);
                let (subject_family, lod, start) = self.subjects[i];
                assert_eq!((subject_family, lod), (i, 0));
                deform_lod(
                    &DeformInput {
                        mesh: mesh.view(),
                        lod: 0,
                        palette: &palette,
                        morph_weights: &[family.weight, 0., 0., 0.],
                    },
                    &mut cpu,
                )
                .unwrap();
                let len = std::mem::size_of_val(&cpu[..]) as u64;
                let staging = d.create_buffer(&g::BufferDescriptor {
                    label: None,
                    size: len,
                    usage: U::COPY_DST | U::MAP_READ,
                    mapped_at_creation: false,
                });
                let mut encoder = d.create_command_encoder(&Default::default());
                encoder.copy_buffer_to_buffer(
                    self.arena.buffer(),
                    u64::from(start) * 44,
                    &staging,
                    0,
                    len,
                );
                q.submit([encoder.finish()]);
                staging
                    .slice(..)
                    .map_async(g::MapMode::Read, |r| r.unwrap());
                d.poll(g::Maintain::Wait);
                let bytes = staging.slice(..).get_mapped_range();
                let gpu: &[Vertex44B] = bytemuck::cast_slice(&bytes);
                assert!(cpu
                    .iter()
                    .zip(&mesh.vertices)
                    .any(|(a, b)| a.position != b.position));
                let height = mesh
                    .vertices
                    .iter()
                    .map(|v| v.position[1])
                    .fold(f32::NEG_INFINITY, f32::max)
                    - mesh
                        .vertices
                        .iter()
                        .map(|v| v.position[1])
                        .fold(f32::INFINITY, f32::min);
                for (a, b) in cpu.iter().zip(gpu) {
                    let err = Vec3::from(a.position).distance(b.position.into()) * 1000. / height;
                    assert!(err <= 0.05 && Vec3::from(a.normal).dot(b.normal.into()) > 0.);
                    max_mm_m = max_mm_m.max(err);
                }
            }
            max_mm_m
        }
    }

    fn instance(i: u32, wet: SurfaceWetness) -> DeformInstance<'static> {
        DeformInstance {
            instance_key: u64::from(i),
            mesh: DeformMeshHandle(i % 2),
            pose_index: i,
            pose_generation: 1,
            palette: &[],
            morph_weights: &[],
            organic: OrganicParams {
                water_film: wet.film,
                soak: wet.soak,
                coat_length_scale: 1.,
                droop_scale: 1.,
                ..Default::default()
            },
            lod_bias_px: 0.,
            casts_shadow: true,
        }
    }

    fn sequence(
        arena: &mut DeformArena,
        mesh: &Str2Mesh,
    ) -> (SurfaceWetness, LodDrawDecision, Value) {
        let params = WetnessParams::new(1., 3.);
        let rain = WetnessExposure {
            rain: 1.,
            immersion: 0.6,
        };
        let mut wet = SurfaceWetness::default();
        wet.step(&params, rain, 0.4);
        let frozen = wet;
        assert!(wet.film > wet.soak && wet.soak > 0.);
        let mut state = LodState::new(0);
        let mut reversed = None;
        let mut finish = None;
        let mut previous = ViewTime::default();
        let mut angles = vec![];
        for frame in 0..=20 {
            wet.step(&params, rain, 0.);
            let now = ViewTime {
                micros: frame * 1_000_000 / 60,
            };
            assert!(frame == 0 || now.micros > previous.micros);
            previous = now;
            assert_eq!(wet, frozen);
            let angle = frame as f32 * 0.09;
            let eye = Vec3::new(angle.sin(), 0., angle.cos())
                * match frame {
                    0..=4 => 32.,
                    5 => 18.,
                    _ => 24.,
                };
            let px = mesh.lods[1].world_error_m * 720. / (eye.length() * 0.6);
            angles.push(px);
            let mut update = |error| {
                state.update(now, &[0., error], |a, b| {
                    reserve_lod_pair(arena, 99, &mesh.lods, a, b)
                })
            };
            if frame == 5 {
                let LodDrawDecision::Crossfade {
                    resident: 0,
                    target: 1,
                    t,
                } = update(1.)
                else {
                    panic!("missing outgoing fade")
                };
                let decision = update(px);
                let LodDrawDecision::Crossfade {
                    resident: 1,
                    target: 0,
                    t: back,
                } = decision
                else {
                    panic!("missing reversed fade")
                };
                let u = 1. - now.micros as f32 / 180000.;
                assert!(
                    (t + back - 1.).abs() < 1e-6 && (back - u * u * (3. - 2. * u)).abs() < 1e-6
                );
                reversed = Some(decision);
            } else {
                let decision = update(px);
                if frame > 5 {
                    assert!((0.85..=1.15).contains(&px));
                    if decision == LodDrawDecision::Steady(0) {
                        assert_eq!(decision.variant(), DrawVariant::Steady);
                        assert!(build_draw_rows(&instance(0, wet), decision, 0)
                            .map(|(l, row)| (l, row.coat[0]))
                            .eq([(0, 0.)]));
                        finish.get_or_insert(now.micros);
                    } else {
                        assert!(finish.is_none());
                    }
                }
            }
        }
        let elapsed = finish.unwrap() - 5 * 1_000_000 / 60;
        assert!((83_333..=196_667).contains(&elapsed));
        assert!(arena.release(99, 1) && arena.slot(99, 0).is_some());
        (
            wet,
            reversed.unwrap(),
            json!({"park_ms":elapsed as f64/1000.,"error_px":angles,"view_micros":previous.micros,"paused_film":wet.film,"paused_soak":wet.soak}),
        )
    }

    fn camera(d: &g::Device, l: &OrganicLayouts, size: [u32; 2], portrait: bool) -> g::BindGroup {
        let vp = Mat4::from_translation(Vec3::new(0., 0., 0.5))
            * Mat4::from_scale(Vec3::new(1., 1., -0.45));
        let mut frame = [[0f32; 4]; 72];
        for (i, m) in [
            vp,
            vp.inverse(),
            vp,
            vp,
            vp,
            Mat4::from_translation(Vec3::NEG_Z * 3.),
        ]
        .iter()
        .enumerate()
        {
            frame[i * 4..i * 4 + 4].copy_from_slice(&m.to_cols_array_2d());
        }
        frame[24] = [4., 5., 6., 0.];
        frame[25] = [0., 0., 3., 0.];
        frame[26] = [0.36, 0., 0.9329523, 0.];
        frame[27] = if portrait {
            [3., 2.8, 2.5, 0.]
        } else {
            [2., 1.9, 1.75, 0.]
        };
        frame[28] = [0.6, 0.72, 0.9, 0.];
        frame[29] = [0.13, 0.3, 0.68, 0.];
        frame[31] = [size[0] as f32, size[1] as f32, 0.01, 100.];
        frame[32] = [0., 1., 1., 0.];
        frame[33] = [0.15, 0., 0., 0.];
        frame[38] = [0., 0., 1., 1.];
        frame[43..47].copy_from_slice(&vp.to_cols_array_2d());
        bind(
            d,
            &l.frame,
            &[buffer(d, U::UNIFORM, &frame).as_entire_binding()],
        )
    }

    fn pose(x: f32, y: f32, s: f32, aspect: f32) -> [[f32; 4]; 5] {
        [
            [s / aspect, 0., 0., x],
            [0., s, 0., y],
            [0., 0., s, 0.],
            [0.; 4],
            [0.; 4],
        ]
    }
    fn group(
        d: &g::Device,
        l: &OrganicLayouts,
        poses: &[[[f32; 4]; 5]],
        rows: &[OrganicDraw64],
    ) -> g::BindGroup {
        let blank = buffer(d, U::STORAGE, &[0u32; 32]);
        bind(
            d,
            &l.scene,
            &[
                buffer(d, U::STORAGE, poses).as_entire_binding(),
                blank.as_entire_binding(),
                blank.as_entire_binding(),
                blank.as_entire_binding(),
                buffer(d, U::STORAGE, rows).as_entire_binding(),
            ],
        )
    }

    struct Studio {
        high: OrganicPipelines,
        single: OrganicPipelines,
        frame: g::BindGroup,
        close: g::BindGroup,
        world: g::BindGroup,
        shadow_world: g::BindGroup,
        scene: g::BindGroup,
        portrait_scene: g::BindGroup,
        materials: Vec<OrganicMaterialBindings>,
        shadow: g::TextureView,
        depth: g::TextureView,
        hdr: g::TextureView,
        aux: g::TextureView,
        resolved: g::TextureView,
        output: g::Texture,
        post: g::RenderPipeline,
        source: g::BindGroup,
        empty: g::BindGroup,
        rigid_control: g::Buffer,
        rigid_indices: g::Buffer,
        rigid_count: u32,
        plan: UiScenePlan,
        tile: PortraitTarget,
        ui: Value,
    }

    impl Studio {
        fn new(
            d: &g::Device,
            q: &g::Queue,
            root: &Path,
            m: &Str2Mesh,
            wet: SurfaceWetness,
            decision: LodDrawDecision,
        ) -> Self {
            use g::TextureViewDimension::{Cube, D2, D3};
            use strata_render::pipeline::*;
            use Resource::{Sampler, TextureView as Tex};
            let l = OrganicLayouts::new(d);
            let high = OrganicPipelines::new(d, &l, 4).unwrap();
            let single = OrganicPipelines::new(d, &l, 1).unwrap();
            let frame = camera(d, &l, SIZE, false);
            let close = camera(d, &l, [256; 2], true);
            let sampled = |dim, size, format, bytes: &[u8]| {
                let mut desc = texture(size, format, T::TEXTURE_BINDING, 1);
                if dim == D3 {
                    desc.dimension = g::TextureDimension::D3;
                }
                if dim == Cube {
                    desc.size.depth_or_array_layers = 6;
                }
                d.create_texture_with_data(q, &desc, g::util::TextureDataOrder::LayerMajor, bytes)
                    .create_view(&g::TextureViewDescriptor {
                        dimension: Some(dim),
                        ..Default::default()
                    })
            };
            let ktx = |name: &str| {
                let image = decode_ktx2_levels(&read(root.join(name))).unwrap();
                let h = image.header;
                let mut desc = texture(
                    [h.width, h.height],
                    F::Rgba8UnormSrgb,
                    T::TEXTURE_BINDING,
                    1,
                );
                desc.mip_level_count = h.mip_levels;
                view(&d.create_texture_with_data(
                    q,
                    &desc,
                    g::util::TextureDataOrder::LayerMajor,
                    &image.levels.concat(),
                ))
            };
            let albedo = ktx("subject_family_a.albedo.raw256.ktx2");
            let cards = ktx("cards.ktx2");
            let neutral = sampled(D2, [1; 2], F::Rgba8Unorm, &[128, 128, 128, 255]);
            let detail = sampled(
                g::TextureViewDimension::D2Array,
                [1; 2],
                F::Rgba8Unorm,
                &[128, 128, 128, 255],
            );
            let empty_marks = buffer(d, U::STORAGE, &[0u32; 16]);
            let black = sampled(D2, [1; 2], F::Rgba8Unorm, &[0; 4]);
            let env = sampled(Cube, [1; 2], F::Rgba8Unorm, &[210; 24]);
            let lattice = sampled(D3, [1; 2], F::Rgba8Unorm, &[128; 4]);
            let noise = upload_noise_256(d, q);
            let luts = upload_shading_luts(d, q);
            let sh = buffer(d, U::UNIFORM, &[[0.3f32; 4]; 9]);
            let sampler = d.create_sampler(&g::SamplerDescriptor {
                mag_filter: g::FilterMode::Linear,
                min_filter: g::FilterMode::Linear,
                mipmap_filter: g::FilterMode::Linear,
                ..Default::default()
            });
            let compare = d.create_sampler(&g::SamplerDescriptor {
                compare: Some(g::CompareFunction::LessEqual),
                ..Default::default()
            });
            let materials = m
                .material_params
                .iter()
                .map(|&mat| {
                    OrganicMaterialBindings::new(
                        d,
                        &l,
                        mat,
                        &OrganicTextures {
                            albedo_alpha: if mat.slots[0][0] == OrganicModel::Card as u8 as f32 {
                                &cards
                            } else {
                                &albedo
                            },
                            normal_map: &neutral,
                            orm_thick: &neutral,
                            aux_a: &neutral,
                            aux_b: &noise,
                            surf_sampler: &sampler,
                            env: &env,
                            shading_luts: &luts,
                            sh: &sh,
                        },
                    )
                    .unwrap()
                })
                .collect();
            let depth_array = |edge| {
                let mut desc = texture(
                    [edge; 2],
                    DEPTH,
                    T::RENDER_ATTACHMENT | T::TEXTURE_BINDING,
                    1,
                );
                desc.size.depth_or_array_layers = 3;
                d.create_texture(&desc)
            };
            let cascades = depth_array(1024);
            let shadow = cascades.create_view(&g::TextureViewDescriptor {
                dimension: Some(D2),
                array_layer_count: Some(1),
                ..Default::default()
            });
            let spot = view(&d.create_texture(&texture([1; 2], DEPTH, T::TEXTURE_BINDING, 1)));
            let world_group = |map: &g::TextureView| {
                bind(
                    d,
                    &l.world,
                    &[
                        Tex(map),
                        Sampler(&compare),
                        Tex(&neutral),
                        Sampler(&sampler),
                        Tex(&neutral),
                        Tex(&lattice),
                        Tex(&detail),
                        Tex(&neutral),
                        Tex(&neutral),
                        Tex(&spot),
                        empty_marks.as_entire_binding(),
                        empty_marks.as_entire_binding(),
                    ],
                )
            };
            let world = world_group(&view(&cascades));
            let shadow_world = world_group(&view(&depth_array(1)));
            let mut poses = vec![];
            let mut rows = vec![];
            for i in 0..55 {
                let (x, y, scale) = if i < 15 {
                    (
                        -0.37 + (i % 5) as f32 * 0.21,
                        0.74 - (i / 5) as f32 * 0.43,
                        0.205,
                    )
                } else {
                    let k = i - 15;
                    (
                        -0.45 + (k % 10) as f32 * 0.118,
                        -0.4 - (k / 10) as f32 * 0.17,
                        0.079,
                    )
                };
                poses.push(pose(x, y, scale, 16. / 9.));
                rows.push(
                    build_draw_rows(&instance(i, wet), LodDrawDecision::Steady(0), 0)
                        .next()
                        .unwrap()
                        .1,
                );
            }
            poses.push(pose(0.65, 0.34, 0.13, 16. / 9.));
            rows.push(
                build_draw_rows(&instance(55, wet), LodDrawDecision::Steady(0), 0)
                    .next()
                    .unwrap()
                    .1,
            );
            rows.extend(build_draw_rows(&instance(0, wet), decision, 0).map(|(_, row)| row));
            for i in 0..15 {
                let shells: Vec<_> =
                    draw::shell_rows(&instance(i, wet), LodDrawDecision::Steady(0), 0, 6)
                        .map(|(_, row)| row)
                        .collect();
                rows.extend(shells.into_iter().rev());
            }
            let scene = group(d, &l, &poses, &rows);
            let portrait_scene = group(d, &l, &[pose(0., -0.94, 1.8, 1.)], &rows[..1]);
            let mut rigid = MeshBuilder::default();
            rigid.add_icosphere(1., 2);
            let rigid_control = buffer(d, U::VERTEX, &rigid.vertices);
            let rigid_indices = buffer(d, U::INDEX, &rigid.indices);
            let rigid_count = rigid.indices.len() as u32;
            let attachment =
                |format| view(&d.create_texture(&texture(SIZE, format, T::RENDER_ATTACHMENT, 4)));
            let (depth, hdr, aux) = (attachment(DEPTH), attachment(HDR), attachment(AUX));
            let resolved = view(&d.create_texture(&texture(
                SIZE,
                HDR,
                T::RENDER_ATTACHMENT | T::TEXTURE_BINDING,
                1,
            )));
            let output = d.create_texture(&texture(
                SIZE,
                OUTPUT,
                T::RENDER_ATTACHMENT | T::COPY_SRC,
                1,
            ));
            let layout = |id| LAYOUT_DESCS.iter().find(|r| r.id == id).unwrap().build(d);
            let post_layout = layout(LayoutId::Post);
            let unused = layout(LayoutId::Empty);
            let empty = bind(d, &unused, &[]);
            let source = bind(
                d,
                &post_layout,
                &[
                    Tex(&resolved),
                    Tex(&black),
                    Tex(&black),
                    Sampler(&sampler),
                    Tex(&black),
                    Tex(&neutral),
                ],
            );
            let post = build_pipeline(
                d,
                &PipelineDesc {
                    label: "post",
                    module: &shading::create_module(d, "post", shading::POST),
                    vertex_entry: "screen",
                    fragment_entry: Some("post"),
                    layout: &d.create_pipeline_layout(&g::PipelineLayoutDescriptor {
                        label: None,
                        bind_group_layouts: &[&l.frame, &unused, &unused, &post_layout],
                        push_constant_ranges: &[],
                    }),
                    vertex_layout: VertexLayout::None,
                    depth: DepthMode::Off,
                    depth_bias: Default::default(),
                    coverage: CoverageMode::Opaque,
                    sample_count: 1,
                    cull_mode: None,
                    color_targets: &[ColorTargetDesc {
                        format: OUTPUT,
                        blend: None,
                        write_mask: g::ColorWrites::ALL,
                    }],
                },
            )
            .unwrap();
            let (dashboard, mut ui) = dashboard();
            let mut compiler = UiCompiler::new();
            let mut plan = compiler.prepare(&dashboard, SIZE, 1.);
            let lut = std::array::from_fn(|i| [i as u8, 165, 255 - i as u8, 255]);
            let mut textures = UiTextures::new(d, q, &compiler, &[lut; 8]);
            let heat: Vec<_> = (0..4096)
                .map(|i| {
                    if i % 64 < 8 {
                        HEATMAP_MISSING_SENTINEL
                    } else {
                        i as f32 / 4095.
                    }
                })
                .collect();
            assert_eq!(heat[0], -65504.);
            let map = heatmap_texture(d, q, [64, 64], &heat);
            assert_eq!(map.format(), F::R16Float);
            textures.heatmap = Some(map);
            let tile =
                PortraitTarget::for_ui(d, 256, &mut textures, &compiler, &plan, 2 * BYTES).unwrap();
            assert_eq!(tile.tile_atlas().sample_count(), 1);
            assert_eq!(tile.atlas.tracked_bytes, textures.pool_bytes(&plan));
            UiScenePipeline::new(d, OUTPUT)
                .unwrap()
                .upload(d, &mut plan, &output, &textures)
                .unwrap();
            for v in [UiView::HeatmapR16F, UiView::PortraitAtlas] {
                assert!(plan.runs.iter().any(|r| r.view == v));
            }
            assert!(plan.instance_count > 1000);
            ui["instances"] = json!(plan.instance_count);
            Self {
                high,
                single,
                frame,
                close,
                world,
                shadow_world,
                scene,
                portrait_scene,
                materials,
                shadow,
                depth,
                hdr,
                aux,
                resolved,
                output,
                post,
                source,
                empty,
                rigid_control,
                rigid_indices,
                rigid_count,
                plan,
                tile,
                ui,
            }
        }

        fn encode(
            &self,
            enc: &mut g::CommandEncoder,
            world: &Crowd,
            families: &[Family; 2],
            queries: &g::QuerySet,
            base: u32,
            reverse: bool,
            transition: bool,
        ) {
            let writes = |i: u32| {
                Some(g::RenderPassTimestampWrites {
                    query_set: queries,
                    beginning_of_pass_write_index: Some(base + i * 2),
                    end_of_pass_write_index: Some(base + i * 2 + 1),
                })
            };
            let count = world.compute.encode_pass0(
                enc,
                Some(&world.prepared),
                Some(g::ComputePassTimestampWrites {
                    query_set: queries,
                    beginning_of_pass_write_index: Some(base),
                    end_of_pass_write_index: Some(base + 1),
                }),
            );
            assert_eq!(count, 6);
            let color = |view, resolve, clear| {
                Some(g::RenderPassColorAttachment {
                    view,
                    resolve_target: resolve,
                    ops: g::Operations {
                        load: g::LoadOp::Clear(clear),
                        store: g::StoreOp::Discard,
                    },
                })
            };
            let attachments = [
                color(
                    &self.hdr,
                    Some(&self.resolved),
                    g::Color {
                        r: 0.035,
                        g: 0.07,
                        b: 0.14,
                        a: 1.,
                    },
                ),
                color(&self.aux, None, g::Color::TRANSPARENT),
            ];
            let body = [
                OpaqueBody::FurBase,
                OpaqueBody::Skin,
                OpaqueBody::Skin,
                OpaqueBody::Eye,
                OpaqueBody::Eye,
            ];
            for phase in 1..=3 {
                let shadow = phase == 1;
                let main = phase == 3;
                let mut pass = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some(PASSES[phase as usize]),
                    timestamp_writes: writes(phase),
                    color_attachments: if main { &attachments } else { &[] },
                    depth_stencil_attachment: Some(g::RenderPassDepthStencilAttachment {
                        view: if shadow { &self.shadow } else { &self.depth },
                        stencil_ops: None,
                        depth_ops: Some(g::Operations {
                            load: if main {
                                g::LoadOp::Load
                            } else {
                                g::LoadOp::Clear(1.)
                            },
                            store: if main {
                                g::StoreOp::Discard
                            } else {
                                g::StoreOp::Store
                            },
                        }),
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &self.frame, &[]);
                pass.set_bind_group(2, &self.scene, &[]);
                pass.set_bind_group(
                    3,
                    if shadow {
                        &self.shadow_world
                    } else {
                        &self.world
                    },
                    &[],
                );
                let pipeline = |slot: usize, variant: DrawVariant| {
                    if shadow {
                        "shadow"
                    } else if !main {
                        variant.depth_pipeline()
                    } else if slot == 5 {
                        "organic_card"
                    } else {
                        variant.color_pipeline(body[slot])
                    }
                };
                let subject_order = |count| {
                    (0..count).map(move |index| if reverse { count - index - 1 } else { index })
                };
                let bind_subject = |pass: &mut g::RenderPass<'_>, i: usize, card| {
                    let (f, lod, start) = world.subjects[i];
                    let family = &families[f];
                    pass.set_vertex_buffer(0, world.arena.buffer().slice(u64::from(start) * 44..));
                    pass.set_index_buffer(family.indices.slice(..), g::IndexFormat::Uint32);
                    if card {
                        pass.set_vertex_buffer(
                            1,
                            family
                                .groom
                                .slice(u64::from(family.mesh.lods[lod].vertex_start) * 16..),
                        );
                    }
                    &family.ranges[lod]
                };
                let transition = transition && !shadow;
                let slots = if main {
                    self.materials.len()
                } else {
                    body.len()
                };
                for slot in 0..slots {
                    pass.set_pipeline(&self.high.pipelines[pipeline(slot, DrawVariant::Steady)]);
                    pass.set_bind_group(1, &self.materials[slot].material_organic, &[]);
                    if slot == 1 {
                        pass.set_vertex_buffer(0, self.rigid_control.slice(..));
                        pass.set_index_buffer(self.rigid_indices.slice(..), g::IndexFormat::Uint32);
                        pass.draw_indexed(0..self.rigid_count, 0, 55..56);
                    }
                    for i in subject_order(world.subjects.len()) {
                        if transition && i == 0 && slot == 0 {
                            continue;
                        }
                        let ranges = bind_subject(&mut pass, i, slot == 5);
                        pass.draw_indexed(ranges[slot].1.clone(), 0, i as u32..i as u32 + 1);
                    }
                }
                if transition {
                    let ranges = bind_subject(&mut pass, 0, false);
                    for side in if reverse { [1, 0] } else { [0, 1] } {
                        let row = 56 + side;
                        let slot = side as usize;
                        pass.set_pipeline(
                            &self.high.pipelines[pipeline(slot, DrawVariant::Dither)],
                        );
                        pass.set_bind_group(1, &self.materials[slot].material_organic, &[]);
                        pass.draw_indexed(ranges[0].1.clone(), 0, row..row + 1);
                    }
                }
                if main {
                    pass.set_pipeline(&self.high.pipelines["organic_shell"]);
                    pass.set_bind_group(
                        1,
                        self.materials[0].material_organic_shell.as_ref().unwrap(),
                        &[],
                    );
                    for i in subject_order(15) {
                        if transition && i == 0 {
                            continue;
                        }
                        let ranges = bind_subject(&mut pass, i, false);
                        let row = 58 + i as u32 * 6;
                        pass.draw_indexed(ranges[0].1.clone(), 0, row..row + 6);
                    }
                }
            }
            {
                let mut pass = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("post"),
                    timestamp_writes: writes(4),
                    color_attachments: &[Some(g::RenderPassColorAttachment {
                        view: &view(&self.output),
                        resolve_target: None,
                        ops: g::Operations {
                            load: g::LoadOp::Clear(g::Color::BLACK),
                            store: g::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.post);
                for (i, group) in [&self.frame, &self.empty, &self.empty, &self.source]
                    .into_iter()
                    .enumerate()
                {
                    pass.set_bind_group(i as u32, group, &[]);
                }
                pass.draw(0..3, 0..1);
            }
            let family = &families[0];
            let draws: Vec<_> = family.ranges[0]
                .iter()
                .map(|(slot, r)| PortraitDraw {
                    surface: if *slot == 5 {
                        PortraitSurface::Card(family.groom.slice(..))
                    } else {
                        PortraitSurface::Body(body[*slot])
                    },
                    material: &self.materials[*slot].material_organic,
                    vertices: world
                        .arena
                        .buffer()
                        .slice(u64::from(world.subjects[0].2) * 44..),
                    indices: family
                        .indices
                        .slice(u64::from(r.start) * 4..u64::from(r.end) * 4),
                    index_count: r.end - r.start,
                    row: 0,
                })
                .collect();
            self.tile
                .render_and_resolve_tile(
                    enc,
                    0,
                    &PortraitScene {
                        pipelines: &self.single,
                        frame: &self.close,
                        scene: &self.portrait_scene,
                        world: &self.world,
                        draws: &draws,
                    },
                    [writes(5), writes(6), writes(7)],
                )
                .unwrap();
            self.plan.render(enc, g::LoadOp::Load, writes(8));
        }

        fn pixels(&self, d: &g::Device, q: &g::Queue) -> Vec<u8> {
            let future =
                strata_render::readback::readback_rgba_async(d, q, &self.output, SIZE[0], SIZE[1]);
            d.poll(g::Maintain::Wait);
            pollster::block_on(future).unwrap()
        }
    }

    fn check_pixels(pixels: &[u8]) {
        let at = |x: usize, y: usize| {
            let i = 4 * (x + y * SIZE[0] as usize);
            &pixels[i..i + 4]
        };
        for (label, x, y) in [
            ("family A", 806, 188),
            ("family B", 1075, 188),
            ("rigid", 2112, 475),
            ("portrait", 2368, 188),
            ("heatmap", 2368, 1178),
            ("chart", 282, 159),
        ] {
            let mut colors = std::collections::BTreeSet::new();
            for v in y - 60..y + 60 {
                for u in x - 60..x + 60 {
                    colors.insert(at(u, v));
                }
            }
            assert!(colors.len() > 4, "blank {label}, {} colors", colors.len());
        }
    }

    #[link(name = "Metal", kind = "framework")]
    unsafe extern "C" {
        fn MTLCreateSystemDefaultDevice() -> *mut std::ffi::c_void;
    }
    #[link(name = "objc")]
    unsafe extern "C" {
        fn sel_registerName(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
        fn objc_msgSend();
    }
    unsafe extern "C" {
        fn getloadavg(load: *mut f64, count: i32) -> i32;
    }
    fn load() -> f64 {
        let mut avg = 0.;
        assert_eq!(unsafe { getloadavg(&mut avg, 1) }, 1);
        avg
    }

    /// Record the process's live Metal allocations, including private engine
    /// resources and driver padding. Sample while the capture staging is live.
    fn allocated() -> u64 {
        use std::ffi::c_void;
        type Id = *mut c_void;
        unsafe {
            let device = MTLCreateSystemDefaultDevice();
            assert!(!device.is_null());
            let bytes =
                std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Id, Id) -> u64>(
                    objc_msgSend,
                )(device, sel_registerName(c"currentAllocatedSize".as_ptr()));
            std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Id, Id)>(
                objc_msgSend,
            )(device, sel_registerName(c"release".as_ptr()));
            bytes
        }
    }
    fn sha() -> String {
        std::env::var("STRATA_E2E_SHA").unwrap_or_else(|_| {
            let git = std::process::Command::new("git")
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(git.status.success());
            String::from_utf8(git.stdout).unwrap().trim().to_owned()
        })
    }
    fn p95(samples: &mut [f64]) -> f64 {
        samples.sort_unstable_by(f64::total_cmp);
        samples[(samples.len() * 95).div_ceil(100) - 1]
    }
    struct Run {
        metrics: [f64; 4],
        record: Value,
        profile: [f64; 9],
    }
    struct Bench<'a> {
        d: &'a g::Device,
        q: &'a g::Queue,
        studio: &'a Studio,
        crowd: &'a Crowd,
        families: &'a [Family; 2],
        queries: g::QuerySet,
        resolve: g::Buffer,
        staging: g::Buffer,
    }
    impl Bench<'_> {
        fn render(&self, index: u32, reverse: bool, transition: bool) {
            let mut enc = self.d.create_command_encoder(&Default::default());
            self.studio.encode(
                &mut enc,
                self.crowd,
                self.families,
                &self.queries,
                index * QUERIES,
                reverse,
                transition,
            );
            self.q.submit([enc.finish()]);
            self.d.poll(g::Maintain::Wait);
        }

        fn run(&self, reverse: bool, expected: u64) -> Run {
            let mut peak = allocated();
            let mut frame = vec![];
            let mut slice = vec![];
            let mut profile = [0.; 9];
            let mut ring = GpuTimestampRing::new();
            let mut spikes = FrameSpikeRing::new(32);
            let period = f64::from(self.q.get_timestamp_period());
            let mut bad = 0;
            let load_before = load();
            for first in (0..WARM + FRAMES).step_by(BATCH) {
                let count = BATCH.min(WARM + FRAMES - first);
                for i in 0..count {
                    let mut enc = self.d.create_command_encoder(&Default::default());
                    self.studio.encode(
                        &mut enc,
                        self.crowd,
                        self.families,
                        &self.queries,
                        i as u32 * QUERIES,
                        reverse,
                        false,
                    );
                    self.q.submit([enc.finish()]);
                    while !self.d.poll(g::Maintain::Poll).is_queue_empty() {
                        std::hint::spin_loop();
                    }
                }

                let query_count = QUERIES * count as u32;
                let size = u64::from(query_count) * 8;
                let mut resolver = self.d.create_command_encoder(&Default::default());
                resolver.resolve_query_set(&self.queries, 0..query_count, &self.resolve, 0);
                resolver.copy_buffer_to_buffer(&self.resolve, 0, &self.staging, 0, size);
                self.q.submit([resolver.finish()]);
                let staging = self.staging.slice(..size);
                staging.map_async(g::MapMode::Read, |r| r.unwrap());
                self.d.poll(g::Maintain::Wait);
                let bytes = staging.get_mapped_range();
                for (i, pairs) in bytemuck::cast_slice::<_, [[u64; 2]; 9]>(&bytes)
                    .iter()
                    .enumerate()
                {
                    if first + i < WARM {
                        continue;
                    }
                    let intervals: [_; 9] = std::array::from_fn(|j| {
                        let [a, b] = pairs[j];
                        if a == 0 || b <= a {
                            bad += 1;
                        }
                        (
                            PASSES[j],
                            (a as f64 * period).round() as u64,
                            (b as f64 * period).round() as u64,
                        )
                    });
                    assert_eq!(bad, 0, "invalid GPU boundary {intervals:?}");
                    let begin = intervals.iter().map(|r| r.1).min().unwrap();
                    let finish = intervals.iter().map(|r| r.2).max().unwrap();
                    frame.push((finish - begin) as f64 / 1e6);
                    ring.record_slot(
                        0,
                        &intervals[1..],
                        TimerSource::GpuBoundary,
                        7.60,
                        (first + i) as u64,
                        &mut spikes,
                    )
                    .unwrap();
                    assert_eq!(ring.last_timer_source, Some(TimerSource::GpuBoundary));
                    profile[0] += (intervals[0].2 - intervals[0].1) as f64 / 1e6;
                    for (total, pass) in profile[1..].iter_mut().zip(&ring.last_passes) {
                        *total += pass.marginal_added_ms;
                    }
                    slice.push(
                        ring.last_passes[4..]
                            .iter()
                            .map(|pass| pass.marginal_added_ms)
                            .sum(),
                    );
                }
                drop(bytes);
                self.staging.unmap();
                peak = peak.max(allocated());
            }
            let capture = strata_render::readback::readback_rgba_async(
                self.d,
                self.q,
                &self.studio.output,
                SIZE[0],
                SIZE[1],
            );
            peak = peak.max(allocated());
            self.d.poll(g::Maintain::Wait);
            let pixels = pollster::block_on(capture).unwrap();
            let digest = fnv1a64(&pixels);
            assert_eq!(digest, expected, "frame changed under reversed submission");
            assert_eq!(frame.len(), FRAMES);
            assert_eq!(slice.len(), FRAMES);
            let ui = self.studio.tile.atlas.tracked_bytes;
            assert!(
                peak > ui + self.crowd.arena.buffer().size() + u64::from(SIZE[0] * SIZE[1]) * 64,
                "missing Metal allocations: {peak}"
            );
            let metrics = [p95(&mut frame), p95(&mut slice), peak as f64, ui as f64];
            let profile = profile.map(|v| v / FRAMES as f64);
            let record = json!({"order":if reverse{"reverse"}else{"forward"},"frame_p95_ms":metrics[0],"ui_p95_ms":metrics[1],"peak_bytes":peak,"ui_bytes":ui,"mean_pass_ms":profile,"load_avg_1m":[load_before,load()],"rgba8_fnv1a64":format!("{digest:016x}"),"work_count":frame.len(),"errors":bad});
            eprintln!("{record}");
            Run {
                metrics,
                record,
                profile,
            }
        }
    }

    pub fn execute(root: &Path, out: &Path) {
        let instance = g::Instance::new(&g::InstanceDescriptor {
            backends: g::Backends::METAL,
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&g::RequestAdapterOptions {
            power_preference: g::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
        }))
        .expect("hardware Metal adapter required");
        let info = adapter.get_info();
        assert_eq!(info.backend, g::Backend::Metal);
        assert_ne!(info.device_type, g::DeviceType::Cpu);
        let available = adapter.features();
        assert!(
            available.contains(g::Features::TIMESTAMP_QUERY),
            "Metal adapter {} lacks TIMESTAMP_QUERY",
            info.name
        );
        let required_features =
            g::Features::TIMESTAMP_QUERY | (available & g::Features::TEXTURE_COMPRESSION_BC);
        let (d, q) = pollster::block_on(adapter.request_device(
            &g::DeviceDescriptor {
                required_features,
                ..Default::default()
            },
            None,
        ))
        .expect("Metal device with GPU timestamps required");
        assert_eq!(d.features(), required_features);

        let mut selector = strata_render::texture::TextureVariantSelector::default();
        let mut device_recovery = Vec::new();
        for (features, generation, variant) in [
            (g::Features::TEXTURE_COMPRESSION_BC, 1, TextureVariant::Bc),
            (g::Features::empty(), 2, TextureVariant::Raw256),
            (
                g::Features::TEXTURE_COMPRESSION_ASTC,
                3,
                TextureVariant::Astc,
            ),
        ] {
            let (selected, invalidated) = selector.refresh(features, generation);
            assert_eq!((selected, invalidated), (variant, true));
            let (_, repeat_invalidated) = selector.refresh(features, generation);
            assert!(!repeat_invalidated);
            device_recovery.push(json!({
                "generation": generation,
                "features": format!("{features:?}"),
                "variant": format!("{selected:?}"),
                "invalidated": invalidated,
                "repeat_invalidated": repeat_invalidated,
            }));
        }
        let (variant, generation_only_invalidated) =
            selector.refresh(g::Features::TEXTURE_COMPRESSION_ASTC, 4);
        assert_eq!(
            (variant, generation_only_invalidated),
            (TextureVariant::Astc, true)
        );

        let families = [
            Family::load(&d, root, IDS[0]),
            Family::load(&d, root, IDS[1]),
        ];
        let mut crowd = Crowd::new(&d, &families);
        let deform_err = crowd.verify(&d, &q, &families);
        assert!(deform_err > 0.0 && deform_err <= 0.05);
        let (wet, reversed, seq_json) = sequence(&mut crowd.arena, &families[0].mesh);
        let studio = Studio::new(&d, &q, root, &families[0].mesh, wet, reversed);

        let queries = d.create_query_set(&g::QuerySetDescriptor {
            label: Some("decision GPU timestamps"),
            ty: g::QueryType::Timestamp,
            count: QUERIES * BATCH as u32,
        });
        let resolve = d.create_buffer(&g::BufferDescriptor {
            label: Some("decision timestamp resolve"),
            size: BYTES,
            usage: U::COPY_SRC | U::QUERY_RESOLVE,
            mapped_at_creation: false,
        });
        let staging = d.create_buffer(&g::BufferDescriptor {
            label: Some("decision timestamp readback"),
            size: BYTES,
            usage: U::COPY_DST | U::MAP_READ,
            mapped_at_creation: false,
        });
        let bench = Bench {
            d: &d,
            q: &q,
            studio: &studio,
            crowd: &crowd,
            families: &families,
            queries,
            resolve,
            staging,
        };

        let transition_digests = |reverse| {
            [0, 1].map(|_| {
                bench.render(0, reverse, true);
                let pixels = studio.pixels(&d, &q);
                check_pixels(&pixels);
                fnv1a64(&pixels)
            })
        };
        let forward = transition_digests(false);
        let reverse = transition_digests(true);
        assert_eq!(
            forward, reverse,
            "coplanar transition changed with submission order"
        );
        let [_, fwd_digest] = forward;
        let [_, rev_digest] = reverse;

        bench.render(0, false, false);
        bench.render(0, false, false);
        let steady_pixels = studio.pixels(&d, &q);
        check_pixels(&steady_pixels);
        let steady_digest = fnv1a64(&steady_pixels);
        image::RgbaImage::from_raw(SIZE[0], SIZE[1], steady_pixels)
            .unwrap()
            .save(out.join("e2e_frame.png"))
            .unwrap();

        let aa = [
            bench.run(false, steady_digest),
            bench.run(false, steady_digest),
        ];
        let a1 = aa[0].metrics[0];
        let a2 = aa[1].metrics[0];
        assert!(a1 > 0.0 && a2 > 0.0);
        let aa_noise_pct = (a2 - a1) / a1 * 100.0;
        let runs =
            [false, true, false, true, false].map(|reverse| bench.run(reverse, steady_digest));
        let load_avg_1m = load();
        let core_count = std::thread::available_parallelism().map_or(1, |n| n.get());
        let busy_host = load_avg_1m >= core_count as f64 * 0.5;
        let git_sha = sha();
        let pass_means: [f64; PASSES.len()] = std::array::from_fn(|i| {
            runs.iter().map(|run| run.profile[i]).sum::<f64>() / runs.len() as f64
        });
        let mean_pass_ms = PASSES
            .into_iter()
            .zip(pass_means)
            .map(|(pass, mean)| (pass.to_owned(), json!(mean)))
            .collect::<serde_json::Map<_, _>>();
        let slowest_pass = |range: std::ops::Range<usize>| {
            let i = range
                .max_by(|&a, &b| pass_means[a].total_cmp(&pass_means[b]))
                .unwrap();
            PASSES[i]
        };
        let frame_work: usize = runs
            .iter()
            .map(|run| run.record["work_count"].as_u64().unwrap() as usize)
            .sum();
        let frame_errors: u64 = runs
            .iter()
            .map(|run| run.record["errors"].as_u64().unwrap())
            .sum();
        let metric = |mut values: Vec<f64>, unit, cap, work_count, error_count, limiter| {
            let tail = p95(&mut values);
            let middle = values.len() / 2;
            let median = (values[middle] + values[(values.len() - 1) / 2]) / 2.0;
            json!({
                "unit": unit,
                "cap": cap,
                "run_count": values.len(),
                "median": median,
                "min": values[0],
                "max": values[values.len() - 1],
                "p95": tail,
                "aa_noise_pct": aa_noise_pct,
                "timer_source": "GpuBoundary",
                "load_avg_1m": load_avg_1m,
                "core_count": core_count,
                "busy_host": busy_host,
                "git_sha": git_sha,
                "work_count": work_count,
                "error_count": error_count,
                "limiter": limiter,
            })
        };
        let samples = |i: usize| runs.iter().map(|run| run.metrics[i]).collect();
        let metrics = json!({
            "whole_gpu_frame_high_p95_ms": metric(samples(0), "ms", 7.60, frame_work, frame_errors, slowest_pass(0..PASSES.len())),
            "ui_portrait_1440p_p95_ms": metric(samples(1), "ms", 0.50, frame_work, frame_errors, slowest_pass(5..PASSES.len())),
            "peak_tracked_gpu_bytes": metric(samples(2), "bytes", 1_073_741_824.0, frame_work, frame_errors, "live Metal allocations with capture staging"),
            "ui_portrait_watermark_bytes": metric(samples(3), "bytes", 12_582_912.0, frame_work, frame_errors, "UI texture pool and portrait targets"),
            "gpu_vs_cpu_deform_max_err_mm_per_m": metric(
                vec![f64::from(deform_err); families.len()], "mm/m", 0.05, families.len(), 0, "GPU and CPU deformation agreement"
            ),
        });
        let gpu = json!({
            "metrics": metrics,
            "ui": studio.ui,
            "sequence": seq_json,
            "pages": crowd.pages,
            "device_recovery": {
                "simulated": true,
                "selections": device_recovery,
                "generation_only_invalidated": generation_only_invalidated,
            },
            "transition_order_parity": {
                "forward_rgba8_fnv1a64": format!("{fwd_digest:016x}"),
                "reverse_rgba8_fnv1a64": format!("{rev_digest:016x}"),
                "steady_rgba8_fnv1a64": format!("{steady_digest:016x}"),
            },
            "aa_pair": {
                "runs": aa.map(|run| run.record),
                "aa_noise_pct": aa_noise_pct,
            },
            "runs": runs.map(|run| run.record),
            "warmup_frames_per_run": WARM,
            "measured_frames_per_run": FRAMES,
            "mean_pass_ms": mean_pass_ms,
            "pass_timing": "marginal GPU boundary coverage in encoding order",
            "adapter": {
                "name": info.name,
                "backend": format!("{:?}", info.backend),
                "device_type": format!("{:?}", info.device_type),
                "enabled_features": format!("{required_features:?}"),
            },
            "load_avg_1m": load_avg_1m,
            "core_count": core_count,
            "busy_host": busy_host,
            "git_sha": git_sha,
            "timer_source": "GpuBoundary",
        });
        write_json(root.join("gpu.json"), &gpu);
    }
}
