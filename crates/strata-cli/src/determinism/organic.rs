//! Fixed-clock organic replay proof. The bare-WASM host includes this file by path.

pub mod kernel {
    extern crate alloc;

    use alloc::{string::String, vec, vec::Vec};
    use strata_anim::{
        decode_bank, encode_bank, evaluate_correctives, AnimClip, AnimGraph, AnimGraphInstance,
        AnimLayer, AnimState, AnimTrack, BlinkConfig, BlinkDriver, ClipBankV1, CorrectiveDriver,
        Interpolation, JointDef, JointId, JointTransform, LookAtConfig, LookAtDriver, MorphRig,
        MorphTrack, MorphWeights, Skeleton, TwistLink,
    };
    use strata_asset::{
        apply_filter, decode_index_buffer, decode_index_sequence, decode_vertex_buffer,
        MeshoptFilter, STR2_VERSION,
    };
    use strata_core::{canon_f32, DetHasher, Mat3x4, Pcg32, Quat, Vec2, Vec3};
    use strata_ui::{fate::UiFateLog, UiNodeId};
    use strata_world::{
        presentation::{presentation_digest, PresentationState},
        scene::{EntityRecord, UiNodeDoc},
        ui_fate_adapter::{
            emit_single_ui_edge, UiActivation, UiActivationEdge, UiEdgeDeduplicator, UiEdgeSource,
        },
        wetness::{SurfaceWetness, WetnessExposure, WetnessParams},
        world::DT,
        BodyIntent, EntityId, InputFate, ReplayTape, SceneDoc, TickInputs, World,
    };

    pub const COLUMNS: [&str; 4] = ["world_hash", "fate_hash", "presentation_hash", "codec_hash"];
    pub type Row = [u64; 4];
    const PERIOD: f32 = 12.0 * DT;
    const KEYFRAME: u64 = 10;

    #[derive(Debug)]
    pub struct Divergence {
        pub seed: u64,
        pub tick: u32,
        pub column: &'static str,
        pub expected: u64,
        pub actual: u64,
    }

    fn hash_bytes(hash: &mut DetHasher, bytes: &[u8]) {
        hash.write_u32(bytes.len() as u32);
        for &byte in bytes {
            hash.write_u32(byte.into());
        }
    }

    fn compressed(hex: &str) -> Vec<u8> {
        let text: String = hex.split_ascii_whitespace().collect();
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    macro_rules! fixture {
        ($name:literal) => {
            compressed(include_str!(concat!(
                "../../../strata-asset/tests/fixtures/meshopt/",
                $name,
                ".hex"
            )))
        };
    }

    fn attributes(src: &[u8], count: u32, stride: u32, filter: MeshoptFilter) -> Vec<u8> {
        let mut dst = vec![0; (count * stride) as usize];
        decode_vertex_buffer(&mut dst, count, stride, src).unwrap();
        apply_filter(filter, &mut dst, count, stride).unwrap();
        dst
    }

    /// Retimes the nine quantized gltfpack keys so a short tape crosses several wraps.
    fn clip_bank(times: &[u8], rotations: &[u8], translations: &[u8]) -> ClipBankV1 {
        let float = |bytes: &[u8]| f32::from_le_bytes(bytes[..4].try_into().unwrap());
        let scale = PERIOD / float(&times[times.len() - 4..]);
        let mut track = AnimTrack::new(JointId(0));
        for ((time, rotation), translation) in times
            .chunks_exact(4)
            .zip(rotations.chunks_exact(8))
            .zip(translations.chunks_exact(12))
        {
            let snorm =
                |i: usize| i16::from_le_bytes([rotation[i], rotation[i + 1]]) as f32 / 32767.0;
            let q = Quat::new(snorm(0), snorm(2), snorm(4), snorm(6)).normalize();
            let p = Vec3::new(
                float(translation),
                float(&translation[4..]),
                float(&translation[8..]),
            );
            let t = float(time) * scale;
            track = track.with_rotation(t, q).with_translation(t, p);
        }
        let clip = AnimClip::new("cycle", PERIOD, true)
            .with_track(track)
            .with_event(0.0, "wrap", 1)
            .with_event(0.5, "middle", 2);
        let bytes = encode_bank(&ClipBankV1 {
            clips: vec![clip],
            digest: 0,
        })
        .unwrap();
        decode_bank(&bytes).unwrap()
    }

    pub struct Fixture {
        pub decoded: Vec<(&'static str, Vec<u8>)>,
        codec_hash: u64,
        schema_digest: u64,
        graph: AnimGraph,
        skeleton: Skeleton,
        morphs: MorphRig,
        corrective: CorrectiveDriver,
    }

    impl Fixture {
        pub fn decode() -> Self {
            use MeshoptFilter::{Exponential, Octahedral, Quaternion};
            let times = attributes(&fixture!("clip-times"), 9, 4, MeshoptFilter::None);
            let rotations = attributes(&fixture!("clip-rotations"), 9, 8, Quaternion);
            let translations = attributes(&fixture!("clip-translations"), 9, 12, Exponential);
            let bank = clip_bank(&times, &rotations, &translations);
            let mut triangles = [0; 1536];
            let mut sequence = [0; 34];
            decode_index_buffer(&mut triangles, &fixture!("triangles")).unwrap();
            decode_index_sequence(&mut sequence, &fixture!("sequence")).unwrap();
            let decoded = vec![
                (
                    "positions",
                    attributes(&fixture!("positions"), 323, 8, MeshoptFilter::None),
                ),
                (
                    "triangles",
                    triangles.into_iter().flat_map(u32::to_le_bytes).collect(),
                ),
                (
                    "sequence",
                    sequence.into_iter().flat_map(u32::to_le_bytes).collect(),
                ),
                ("oct8", attributes(&fixture!("oct8"), 289, 4, Octahedral)),
                ("oct16", attributes(&fixture!("oct16"), 289, 8, Octahedral)),
                ("clip-times", times),
                ("clip-rotations", rotations),
                ("clip-translations", translations),
                ("CLIP", encode_bank(&bank).unwrap()),
            ];
            let mut codec = DetHasher::new();
            for (name, data) in &decoded {
                hash_bytes(&mut codec, name.as_bytes());
                hash_bytes(&mut codec, data);
            }
            codec.write_u64(bank.digest);
            let joint = |name: &str, parent| JointDef {
                name: name.into(),
                parent,
                rest_local: JointTransform::IDENTITY,
                inverse_bind: Mat3x4::IDENTITY,
            };
            let skeleton = Skeleton::with_rest_bind(
                vec![joint("root", None), joint("tip", Some(JointId(0)))],
                vec![],
            )
            .unwrap();
            let graph = AnimGraph::new(bank.clips)
                .with_layer(AnimLayer::new("base", vec![AnimState::clip("cycle", 0)]))
                .with_twist_links(vec![TwistLink {
                    source: JointId(0),
                    target: JointId(1),
                    axis_local: Vec3::new(1.0, 1.0, 1.0),
                    fraction: 0.5,
                }]);
            let morphs = MorphRig {
                target_names: vec!["shape".into(), "corrective".into(), "blink".into()],
                clip_tracks: vec![vec![MorphTrack {
                    target: 0,
                    interp: Interpolation::Linear,
                    times: vec![0.0, PERIOD * 0.5, PERIOD],
                    values: vec![0.0, 0.8, 0.0],
                }]],
            };
            let mut schema = DetHasher::new();
            schema.write_u32(STR2_VERSION.into());
            schema.write_u64(bank.digest);
            for joint in skeleton.joints() {
                hash_bytes(&mut schema, joint.name.as_bytes());
            }
            for name in &morphs.target_names {
                hash_bytes(&mut schema, name.as_bytes());
            }
            Self {
                decoded,
                codec_hash: codec.finish(),
                schema_digest: schema.finish(),
                graph,
                skeleton,
                morphs,
                corrective: CorrectiveDriver {
                    id: 1,
                    joints: vec![(JointId(1), Quat::IDENTITY)],
                    radius_rad: 2.0,
                    target: 1,
                    gain: 0.75,
                    wrinkle_zone: Some(0),
                },
            }
        }
    }

    fn scene(seed: u64) -> World {
        let mut doc = SceneDoc::new("organic");
        doc.seed = seed;
        doc.actions = vec!["accept".into(), "dismiss".into()];
        let mut modal = EntityRecord::default();
        modal.components.ui = Some(UiNodeDoc {
            node_id: "panel".into(),
            rect_px: [0, 0, 80, 40],
            z_layer: 4,
            visible: true,
            modal: true,
            captures: vec!["accept".into()],
        });
        doc.entities.insert("panel".into(), modal);
        doc.entities.insert("actor".into(), EntityRecord::default());
        World::from_scene(&doc).unwrap()
    }

    fn input(
        tick: u64,
        rng: &mut Pcg32,
        actor: EntityId,
        dedup: &mut UiEdgeDeduplicator,
    ) -> TickInputs {
        let intent = BodyIntent {
            aim_yaw_pitch: [rng.range_f32(-1.0, 1.0), rng.range_f32(-0.6, 0.6)],
            ..BodyIntent::default()
        };
        let mut inputs = TickInputs::new().with_body_intent(actor, intent);
        let mut log = UiFateLog::default();
        let edge = UiActivationEdge {
            control_id: UiNodeId(1),
            layer: 4,
            tick,
            source: UiEdgeSource::Keyboard,
            action: UiActivation::Activate(rng.range_u32(2) as u16),
        };
        let echo = UiActivationEdge {
            source: UiEdgeSource::ScreenReader,
            ..edge
        };
        assert_eq!(
            emit_single_ui_edge(edge, &mut inputs, &mut log, dedup),
            Some(0)
        );
        assert_eq!(
            emit_single_ui_edge(echo, &mut inputs, &mut log, dedup),
            None
        );
        assert_eq!(log.fate_ordinals(), [(edge.control_id, 0)]);
        inputs
    }

    struct Animation {
        instance: AnimGraphInstance,
        blink: BlinkDriver,
        look: LookAtDriver,
        weights: MorphWeights,
        wraps: u32,
        state: PresentationState,
    }

    impl Animation {
        fn new(f: &Fixture, seed: u64) -> Self {
            Self {
                instance: AnimGraphInstance::new(&f.graph, &f.skeleton).unwrap(),
                blink: BlinkDriver::new(
                    seed,
                    BlinkConfig {
                        min_interval_s: 0.1,
                        max_interval_s: 0.25,
                        close_s: 0.05,
                        open_s: 0.08,
                    },
                ),
                look: LookAtDriver::new(LookAtConfig::default()),
                wraps: 0,
                weights: MorphWeights::with_target_count(f.morphs.target_names.len()),
                state: PresentationState {
                    schema_digest: f.schema_digest,
                    ..PresentationState::default()
                },
            }
        }

        fn step(&mut self, f: &Fixture, target: Vec2, tick: u64) {
            let output = self.instance.step_with_morphs(
                &f.graph,
                &f.skeleton,
                &f.morphs,
                DT,
                &mut self.weights,
            );
            let mut history = DetHasher::new();
            self.instance.hash_into(&mut history);
            output.palette.hash_into(&mut history);
            history.write_u32(output.events.len() as u32);
            for event in output.events {
                if event.event_name == "wrap" {
                    self.wraps += 1;
                }
                hash_bytes(&mut history, event.event_name.as_bytes());
                history.write_u32(canon_f32(event.normalized_time));
                history.write_u32(event.payload_i32 as u32);
            }

            let root = output.local_pose.joints[0].rotation;
            let twist = output.local_pose.joints[1].rotation;
            let forward = twist.rotate_vec3(Vec3::new(0.0, 0.0, 1.0));
            let goal = Vec3::new(target.x, target.y, 1.0).normalize_or_zero();
            let axis = forward.cross(goal);
            let aim = Quat::new(axis.x, axis.y, axis.z, 1.0 + forward.dot(goal)).normalize();
            let post_ik = (aim * twist).normalize();
            let mut wrinkles = [0.0; 4];
            evaluate_correctives(
                core::slice::from_ref(&f.corrective),
                &[root, post_ik],
                &mut self.weights,
                &mut wrinkles,
            );
            self.weights.0[2] = self.blink.step(DT);
            let angles = self.look.step(target, DT);
            for x in [
                post_ik.x,
                post_ik.y,
                post_ik.z,
                post_ik.w,
                wrinkles[0],
                self.blink.timer_s,
                angles.x,
                angles.y,
                self.look.velocity.x,
                self.look.velocity.y,
            ] {
                history.write_u32(canon_f32(x));
            }
            self.state.anim_history_hash = history.finish();
            self.state.morph_weights.clone_from(&self.weights.0);
            self.state.expression_rng_state = self.blink.rng_state();
            self.state.wetness.step(
                &WetnessParams::new(0.7, 1.2),
                WetnessExposure {
                    rain: if tick % 20 < 10 { 0.7 } else { 0.0 },
                    immersion: if tick % 30 < 5 { 1.0 } else { 0.0 },
                },
                DT,
            );
        }
    }

    fn step(f: &Fixture, world: &mut World, anim: &mut Animation, inputs: &TickInputs) -> Row {
        let report = world.step(inputs).unwrap();
        assert_eq!(report.fates.len(), 1);
        let record = &report.fates[0];
        assert_eq!(
            record.fate,
            InputFate::ConsumedByUi {
                ui_entity: world.entity_by_key("panel").unwrap(),
                layer: 4,
            }
        );
        let mut fate = DetHasher::new();
        fate.write_u64(record.tick);
        fate.write_u64(record.seq);
        fate.write_u32(record.action.into());
        fate.write_u32(record.pressed.into());
        hash_bytes(&mut fate, &record.fate.to_bytes());

        let [yaw, pitch] = inputs.body_intents[0].1.aim_yaw_pitch;
        anim.step(f, Vec2::new(yaw, pitch), report.tick);
        assert_eq!(world.state_hash(), report.state_hash);
        [
            report.state_hash,
            fate.finish(),
            presentation_digest(&anim.state),
            f.codec_hash,
        ]
    }

    /// Rows use the zero-based input tick. Replay keyframes use the completed step count.
    pub fn run_seed(
        f: &Fixture,
        seed: u64,
        ticks: u32,
        fault_tick: Option<u32>,
    ) -> Result<Vec<Row>, Divergence> {
        let mut rng = Pcg32::from_seed(seed);
        let mut world = scene(seed);
        let actor = world.entity_by_key("actor").unwrap();
        let start = world.snapshot();
        let mut tape = ReplayTape::start(&world, KEYFRAME);
        let mut anim = Animation::new(f, seed);
        let mut dedup = UiEdgeDeduplicator::default();
        let mut rows = Vec::with_capacity(ticks as usize);
        for tick in 0..ticks {
            let inputs = input(tick.into(), &mut rng, actor, &mut dedup);
            let row = step(f, &mut world, &mut anim, &inputs);
            tape.record(&inputs, &world);
            if world.tick() % KEYFRAME == 0 {
                tape.record_presentation(world.tick(), &anim.state);
            }
            rows.push(row);
        }
        tape.finish(&world);
        if ticks >= 24 {
            assert!(anim.wraps >= 2);
        }
        let seek_tick = u64::from(ticks.saturating_sub(1));
        let mut dry = tape.seek(seek_tick).unwrap();
        assert_eq!(Some(dry.state_hash()), tape.hash_at(seek_tick));
        if let Some(inputs) = tape.frame(seek_tick) {
            let wet = presentation_digest(&anim.state);
            anim.state.wetness = SurfaceWetness::default();
            dry.step(inputs).unwrap();
            assert_eq!(dry.state_hash(), world.state_hash());
            assert_ne!(wet, presentation_digest(&anim.state));
        }

        world.restore(&start);
        let mut replay = Animation::new(f, seed);
        for (tick, expected) in (0..ticks).zip(&rows) {
            let inputs = tape.frame(tick.into()).unwrap();
            let mut actual = step(f, &mut world, &mut replay, inputs);
            if fault_tick == Some(tick) {
                actual[2] ^= 1;
            }
            if let Some(i) = (0..COLUMNS.len()).find(|&i| expected[i] != actual[i]) {
                return Err(Divergence {
                    seed,
                    tick,
                    column: COLUMNS[i],
                    expected: expected[i],
                    actual: actual[i],
                });
            }
            if world.tick() % KEYFRAME == 0 {
                assert_eq!(tape.presentation_digest_at(world.tick()), Some(actual[2]));
            }
        }
        Ok(rows)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use cli::run_organic_cli;

#[cfg(not(target_arch = "wasm32"))]
pub use run_organic_cli as run;

#[cfg(not(target_arch = "wasm32"))]
mod cli {
    use super::super::{
        hex64, target_triple, write_atomic, DEFAULT_START_SEED, MAX_SEEDS, MAX_TICKS,
    };
    use super::kernel::{run_seed, Fixture, COLUMNS};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::{collections::BTreeMap, path::Path};

    const USAGE: &str = "usage: strata determinism run --suite organic --seeds N [--start-seed S] [--ticks T] [--shard i/n] [--backend NAME] [--out FILE] [--json] [--inject-fault]";

    fn shard(value: &str) -> Option<(u64, u64)> {
        let (index, count) = value.split_once('/')?;
        let index = index.parse().ok()?;
        let count = count.parse().ok()?;
        (index < count).then_some((index, count))
    }

    /// Shard by offset from the start seed. Fault injection flips one presentation bit
    /// halfway through the selected seeds and ticks on the rollback pass.
    pub fn run_organic_cli(mut args: &[&str]) -> Result<(), String> {
        let mut count = None;
        let mut start = None;
        let mut ticks = None;
        let mut partition = None;
        let mut backend = None;
        let mut out = None;
        let mut as_json = false;
        let mut inject = false;
        let mut suite = false;
        while !args.is_empty() {
            args = match args {
                ["--suite", "organic", rest @ ..] if !suite => {
                    suite = true;
                    rest
                }
                ["--seeds", v, rest @ ..] if count.is_none() => {
                    count = Some(v.parse::<u64>().map_err(|_| "invalid --seeds")?);
                    rest
                }
                ["--start-seed", v, rest @ ..] if start.is_none() => {
                    start = Some(v.parse::<u64>().map_err(|_| "invalid --start-seed")?);
                    rest
                }
                ["--ticks", v, rest @ ..] if ticks.is_none() => {
                    ticks = Some(v.parse::<u32>().map_err(|_| "invalid --ticks")?);
                    rest
                }
                ["--shard", v, rest @ ..] if partition.is_none() => {
                    partition = Some(shard(v).ok_or("invalid --shard, expected 0 <= i < n")?);
                    rest
                }
                ["--backend", v, rest @ ..] if backend.is_none() && !v.trim().is_empty() => {
                    backend = Some(v.trim());
                    rest
                }
                ["--out", v, rest @ ..] if out.is_none() && !v.trim().is_empty() => {
                    out = Some(Path::new(v));
                    rest
                }
                ["--json", rest @ ..] if !as_json => {
                    as_json = true;
                    rest
                }
                ["--inject-fault", rest @ ..] if !inject => {
                    inject = true;
                    rest
                }
                _ => return Err(USAGE.into()),
            };
        }
        let count = count.ok_or(USAGE)?;
        let start = start.unwrap_or(DEFAULT_START_SEED);
        let ticks = ticks.unwrap_or(60);
        if !(1..=MAX_SEEDS).contains(&count) || !(1..=MAX_TICKS).contains(&ticks) {
            return Err(format!(
                "expected 1..={MAX_SEEDS} seeds and 1..={MAX_TICKS} ticks"
            ));
        }
        start
            .checked_add(count - 1)
            .ok_or("seed range overflows u64")?;
        let (index, parts) = partition.unwrap_or((0, 1));
        if index >= count {
            return Err("shard contains no seeds".into());
        }
        let selected = 1 + (count - 1 - index) / parts;
        let target = target_triple();
        let backend = backend.unwrap_or(&target);
        let fixture = Fixture::decode();
        let assets: BTreeMap<_, _> = fixture
            .decoded
            .iter()
            .map(|(name, bytes)| (*name, format!("{:x}", Sha256::digest(bytes))))
            .collect();
        let mut digest = Sha256::new();
        let mut seeds = Vec::new();
        let mut divergence = None;
        for ordinal in 0..selected {
            let seed = start + index + ordinal * parts;
            let fault = (inject && ordinal == selected / 2).then_some(ticks / 2);
            let rows = match run_seed(&fixture, seed, ticks, fault) {
                Ok(rows) => rows,
                Err(d) => {
                    divergence = Some(d);
                    break;
                }
            };
            let mut tick_columns = Vec::with_capacity(rows.len());
            for (tick, row) in (0..ticks).zip(rows) {
                digest.update(seed.to_le_bytes());
                digest.update(tick.to_le_bytes());
                let mut entry = json!({"tick":tick});
                for (name, value) in COLUMNS.into_iter().zip(row) {
                    digest.update(value.to_le_bytes());
                    entry[name] = json!(hex64(value));
                }
                tick_columns.push(entry);
            }
            seeds.push(json!({"seed":seed,"tick_columns":tick_columns}));
        }
        let first = divergence.as_ref();
        let matrix_digest = format!("{:x}", digest.finalize());
        let report = json!({
            "schema":"strata.determinism-organic/v1","suite":"organic","backend":backend,
            "target_triple":target,"start_seed":start,"seed_count":selected,"ticks":ticks,
            "shard":format!("{index}/{parts}"), "columns":COLUMNS, "asset_sha256":assets,
            "matrix_digest":first.is_none().then_some(&matrix_digest),
            "parity":first.is_none(),"divergences":u32::from(first.is_some()),
            "first_divergent_seed":first.map(|d|d.seed),
            "first_divergent_tick":first.map(|d|d.tick),
            "first_divergent_column":first.map(|d|d.column),
            "left_value":first.map(|d|hex64(d.expected)),"right_value":first.map(|d|hex64(d.actual)),
            "seeds":seeds,
        });
        if as_json || out.is_some() {
            let encoded = report.to_string();
            if let Some(path) = out {
                write_atomic(path, encoded.as_bytes())?;
            }
            if as_json {
                println!("{encoded}");
            }
        }
        if let Some(d) = divergence {
            return Err(format!("organic divergence first_divergent_seed={} first_divergent_tick={} first_divergent_column={} left={:016x} right={:016x}",d.seed,d.tick,d.column,d.expected,d.actual));
        }
        if !as_json {
            println!("organic backend={backend} seed_count={selected} ticks={ticks} shard={index}/{parts} matrix_digest={matrix_digest}");
        }
        Ok(())
    }
}
