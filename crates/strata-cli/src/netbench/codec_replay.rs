use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::time::Instant;

use strata_core::{Bitboard64, Pcg32, Planar8x8};
use strata_net::codec4::{
    decode_strace1, epsilon_m, BodyStateSample, Codec4Session, Codec4TickInput, StraceBodySample,
    StraceFile, StraceTick,
};
use strata_net::wire_v2::{
    DownlinkRepairHeader, DOWNLINK_REPAIR_HEADER_LEN, V2_ENVELOPE_OVERHEAD, V2_MAX_PLAINTEXT_LEN,
};
use strata_world::delta::WorldSnapshotDelta;
use strata_world::scene::{
    CharacterDoc, ColliderDoc, ComponentSet, EntityRecord, ShapeKind, TransformDoc,
};
use strata_world::{BodyIntent, SceneDoc, TickInputs, World};

use crate::{
    median_f64, parse_next_arg, parse_u32, parse_u64, parse_usize, percentile_sorted,
    CodecCompareEntry, CodecReplayMetrics, LossModelSpec, NetbenchReport, RingMaxError,
};

const FIELD_HALF_EXTENT_M: f32 = 1000.0;
const AOI_NEAR_MAX_M: f32 = 120.0;
const AOI_MID_MAX_M: f32 = 350.0;
const AOI_FAR_MAX_M: f32 = 1200.0;
const AOI_NEAR_COUNT: usize = 12;
const AOI_MID_COUNT: usize = 24;
const AOI_NEAR_RATE: f32 = 10.0 / 30.0;
const AOI_MID_RATE: f32 = 3.0 / 30.0;
const AOI_FAR_RATE: f32 = 0.5 / 30.0;
const MAX_BODIES_PER_TICK: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObserverMode {
    Ring,
    Center,
}

#[derive(Clone, Debug)]
struct CodecReplayArgs {
    traces: Vec<String>,
    recipients: usize,
    observer_mode: ObserverMode,
    compare_raw32: bool,
    compare_swd1: bool,
    compare_wire2: bool,
    primary_mode: String,
    loss: LossModelSpec,
    seed: u64,
    side: String,
    scenario: String,
    run_index: u32,
    report: Option<String>,
}

fn parse_args(args: &[String]) -> Result<CodecReplayArgs, String> {
    let mut traces = Vec::new();
    let mut recipients = 128usize;
    let mut observer_mode = ObserverMode::Ring;
    let mut compare_raw = String::from("all");
    let mut loss = LossModelSpec::GilbertElliott {
        p: 0.0068,
        r: 1.0 / 3.0,
        h: 0.0,
        k: 1.0,
    };
    let mut seed = 42u64;
    let mut side_opt: Option<String> = None;
    let mut scenario = String::from("x1-codec");
    let mut run_index = 1u32;
    let mut report: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--trace" => {
                let first = parse_next_arg(args, &mut idx, "--trace")?;
                traces.push(first.to_string());
                while let Some(next) = args.get(idx + 1) {
                    if next.starts_with("--") {
                        break;
                    }
                    traces.push(next.clone());
                    idx += 1;
                }
            }
            "--recipients" => {
                let v = parse_next_arg(args, &mut idx, "--recipients")?;
                recipients = parse_usize(v, "--recipients")?;
            }
            "--observer-mode" => {
                let v = parse_next_arg(args, &mut idx, "--observer-mode")?;
                observer_mode = match v {
                    "ring" => ObserverMode::Ring,
                    "center" => ObserverMode::Center,
                    other => return Err(format!("invalid --observer-mode '{other}'")),
                };
            }
            "--compare" => {
                compare_raw = parse_next_arg(args, &mut idx, "--compare")?.to_string();
            }
            "--loss" => {
                let v = parse_next_arg(args, &mut idx, "--loss")?;
                loss = LossModelSpec::parse(v)?;
            }
            "--seed" => {
                let v = parse_next_arg(args, &mut idx, "--seed")?;
                seed = parse_u64(v, "--seed")?;
            }
            "--side" => {
                side_opt = Some(parse_next_arg(args, &mut idx, "--side")?.to_string());
            }
            "--scenario" => {
                scenario = parse_next_arg(args, &mut idx, "--scenario")?.to_string();
            }
            "--run-index" => {
                let v = parse_next_arg(args, &mut idx, "--run-index")?;
                run_index = parse_u32(v, "--run-index")?;
            }
            "--report" => {
                report = Some(parse_next_arg(args, &mut idx, "--report")?.to_string());
            }
            other => return Err(format!("unknown codec-replay flag '{other}'")),
        }
        idx += 1;
    }

    if traces.is_empty() {
        return Err("codec-replay requires at least one --trace <file>".to_string());
    }
    if recipients == 0 {
        return Err("--recipients must be >= 1".to_string());
    }

    let mut compare_raw32 = false;
    let mut compare_swd1 = false;
    let mut compare_wire2 = false;
    let mut primary_mode = String::from("wire2");
    for token in compare_raw.split(',') {
        match token.trim() {
            "all" => {
                compare_raw32 = true;
                compare_swd1 = true;
                compare_wire2 = true;
                primary_mode = String::from("wire2");
            }
            "raw32" => {
                compare_raw32 = true;
                if !compare_wire2 {
                    primary_mode = String::from("raw32");
                }
            }
            "swd1" => {
                compare_swd1 = true;
                if !compare_wire2 {
                    primary_mode = String::from("swd1");
                }
            }
            "wire2" => {
                compare_wire2 = true;
                primary_mode = String::from("wire2");
            }
            "" => {}
            other => return Err(format!("unknown --compare mode '{other}'")),
        }
    }
    if !(compare_raw32 || compare_swd1 || compare_wire2) {
        return Err("--compare must include raw32, swd1, wire2, or all".to_string());
    }

    let side = side_opt.unwrap_or_else(|| {
        if primary_mode == "raw32" && !compare_wire2 {
            String::from("A")
        } else {
            String::from("B")
        }
    });

    Ok(CodecReplayArgs {
        traces,
        recipients,
        observer_mode,
        compare_raw32,
        compare_swd1,
        compare_wire2,
        primary_mode,
        loss,
        seed,
        side,
        scenario,
        run_index,
        report,
    })
}

fn generate_body_offsets(base_bodies: usize, target_bodies: usize, seed: u64) -> Vec<[f32; 2]> {
    let mut rng = Pcg32::from_seed(seed ^ 0x5EED_C0DE);
    let mut offsets = Vec::with_capacity(target_bodies);
    for idx in 0..target_bodies {
        if idx < base_bodies {
            offsets.push([0.0, 0.0]);
        } else {
            let ox = (rng.next_f32() * 2.0 - 1.0) * (FIELD_HALF_EXTENT_M - 80.0);
            let oz = (rng.next_f32() * 2.0 - 1.0) * (FIELD_HALF_EXTENT_M - 80.0);
            offsets.push([ox, oz]);
        }
    }
    offsets
}

fn generate_observers(count: usize, mode: ObserverMode, seed: u64) -> Vec<[f32; 3]> {
    let mut rng = Pcg32::from_seed(seed ^ 0x0B5E_0001);
    let mut out = Vec::with_capacity(count);
    for idx in 0..count {
        match mode {
            ObserverMode::Center => {
                let angle = (idx as f32) * std::f32::consts::TAU / (count.max(1) as f32);
                let radius = 8.0 + (idx % 4) as f32 * 6.0;
                out.push([radius * angle.cos(), 1.5, radius * angle.sin()]);
            }
            ObserverMode::Ring => {
                let angle = (idx as f32) * std::f32::consts::TAU / (count.max(1) as f32);
                let band = idx % 3;
                let base_r = match band {
                    0 => 90.0,
                    1 => 260.0,
                    _ => 560.0,
                };
                let jitter = (rng.next_f32() - 0.5) * 35.0;
                let radius = (base_r + jitter).max(15.0);
                out.push([radius * angle.cos(), 1.5, radius * angle.sin()]);
            }
        }
    }
    out
}

fn is_active_strace_body(s: &StraceBodySample) -> bool {
    !(s.x == 0.0 && s.y == 0.0 && s.z == 0.0 && s.vx == 0.0 && s.vz == 0.0 && s.grounded == 0)
}

fn replicate_tick_bodies(
    tick: &StraceTick,
    offsets: &[[f32; 2]],
) -> Vec<(u16, BodyStateSample)> {
    let base_len = tick.bodies.len().max(1);
    let mut out = Vec::with_capacity(offsets.len());
    for (idx, offset) in offsets.iter().enumerate() {
        let src = tick
            .bodies
            .get(idx % base_len)
            .copied()
            .unwrap_or(StraceBodySample {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                vx: 0.0,
                vz: 0.0,
                yaw: 0.0,
                pitch: 0.0,
                grounded: 0,
            });
        if !is_active_strace_body(&src) {
            continue;
        }
        let mut sample: BodyStateSample = src.into();
        sample.x = (sample.x + offset[0]).clamp(-FIELD_HALF_EXTENT_M, FIELD_HALF_EXTENT_M);
        sample.z = (sample.z + offset[1]).clamp(-FIELD_HALF_EXTENT_M, FIELD_HALF_EXTENT_M);
        out.push((idx as u16, sample));
    }
    out
}

fn measure_swd1_bytes_per_tick(
    sample_ticks: &[Vec<(u16, BodyStateSample)>],
    recipients: usize,
) -> f64 {
    if sample_ticks.is_empty() || recipients == 0 {
        return 0.0;
    }
    let mut doc = SceneDoc::new("codec_replay_swd1");
    doc.entities.insert(
        "ground".into(),
        EntityRecord {
            parent: None,
            tags: Vec::new(),
            components: ComponentSet {
                transform: Some(TransformDoc {
                    pos: [0.0, -0.5, 0.0],
                    rot: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                }),
                collider: Some(ColliderDoc {
                    shape: ShapeKind::Box,
                    half_extents: [1200.0, 0.5, 1200.0],
                    radius: 0.0,
                    half_height: 0.0,
                    solid: true,
                }),
                ..ComponentSet::default()
            },
        },
    );
    let first = &sample_ticks[0];
    for idx in 0..recipients {
        let pos = first
            .get(idx)
            .map(|(_, s)| [s.x, s.y.max(0.901), s.z])
            .unwrap_or([idx as f32 * 2.0, 0.901, 0.0]);
        doc.entities.insert(
            format!("body_{idx:04}"),
            EntityRecord {
                parent: None,
                tags: Vec::new(),
                components: ComponentSet {
                    transform: Some(TransformDoc {
                        pos,
                        rot: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0, 1.0, 1.0],
                    }),
                    collider: Some(ColliderDoc {
                        shape: ShapeKind::Capsule,
                        half_extents: [0.0, 0.0, 0.0],
                        radius: 0.3,
                        half_height: 0.9,
                        solid: true,
                    }),
                    character: Some(CharacterDoc {
                        move_speed: 6.0,
                        jump_speed: 5.0,
                        gravity: 9.81,
                        radius: 0.3,
                        half_height: 0.9,
                        step_height: 0.3,
                    }),
                    ..ComponentSet::default()
                },
            },
        );
    }
    let Ok(mut world) = World::from_scene(&doc) else {
        return (recipients * 48) as f64;
    };
    let entity_ids: Vec<_> = (0..recipients)
        .filter_map(|idx| world.entity_by_key(&format!("body_{idx:04}")))
        .collect();

    let mut prev_snap = world.snapshot();
    let probe_ticks = sample_ticks.len().min(20);
    let mut total_delta_bytes = 0usize;
    let mut count = 0usize;
    for bodies in sample_ticks.iter().take(probe_ticks) {
        let mut inputs = TickInputs::new();
        for (idx, &entity) in entity_ids.iter().enumerate() {
            if let Some((_, sample)) = bodies.get(idx) {
                inputs = inputs.with_body_intent(
                    entity,
                    BodyIntent {
                        move_xz: [sample.vx, sample.vz],
                        aim_yaw_pitch: [sample.yaw, sample.pitch],
                        jump: !sample.grounded,
                        buttons: 0,
                    },
                );
            }
        }
        if world.step(&inputs).is_ok() {
            let curr_snap = world.snapshot();
            let delta = WorldSnapshotDelta::between(Some(&prev_snap), &curr_snap);
            total_delta_bytes += delta.encode_bytes().len();
            prev_snap = curr_snap;
            count += 1;
        }
    }
    if count == 0 {
        (recipients * 48) as f64
    } else {
        (total_delta_bytes as f64) / (count as f64)
    }
}

struct ReplayTickSlice<'a> {
    net_tick: u32,
    dt_s: f32,
    bodies: &'a [(u16, BodyStateSample)],
    first_active_tick: &'a BTreeMap<u16, u32>,
    part_updates: &'a [(u16, u32)],
    bursts: &'a [strata_net::codec4::StraceBurst],
    occupancy: &'a [(u16, Bitboard64<Planar8x8>)],
}

struct ObserverSimState {
    pos: [f32; 3],
    encoder: Codec4Session,
    decoder: Codec4Session,
    priority: BTreeMap<u16, f32>,
    sent_bodies_by_tick: BTreeMap<u32, Vec<u16>>,
    nacked_resync_bodies: BTreeSet<u16>,
    received_ticks: BTreeMap<u32, bool>,
    ack_queue: VecDeque<(u32, u32)>,
    highest_rx_tick: u32,
    has_rx: bool,
    wire2_bytes: u64,
    wire2_body_bytes: u64,
    emitted_body_records: u64,
    potential_body_updates: u64,
    decode_errors: u64,
    max_err_near: f64,
    max_err_mid: f64,
    max_err_far: f64,
    samples_checked: u64,
    samples_within_eps: u64,
    channel: Option<strata_net::wire_v2::GilbertElliottChannel>,
    packets_sent: u64,
    packets_dropped: u64,
    encode_s: f64,
    decode_s: f64,
}

impl ObserverSimState {
    fn new(pos: [f32; 3], loss: &LossModelSpec, seed: u64) -> Self {
        Self {
            pos,
            encoder: Codec4Session::new(300),
            decoder: Codec4Session::new(300),
            priority: BTreeMap::new(),
            sent_bodies_by_tick: BTreeMap::new(),
            nacked_resync_bodies: BTreeSet::new(),
            received_ticks: BTreeMap::new(),
            ack_queue: VecDeque::new(),
            highest_rx_tick: 0,
            has_rx: false,
            wire2_bytes: 0,
            wire2_body_bytes: 0,
            emitted_body_records: 0,
            potential_body_updates: 0,
            decode_errors: 0,
            max_err_near: 0.0,
            max_err_mid: 0.0,
            max_err_far: 0.0,
            samples_checked: 0,
            samples_within_eps: 0,
            channel: loss.build_channel(seed),
            packets_sent: 0,
            packets_dropped: 0,
            encode_s: 0.0,
            decode_s: 0.0,
        }
    }

    fn reset_for_new_trace(&mut self) {
        self.encoder = Codec4Session::new(300);
        self.decoder = Codec4Session::new(300);
        self.priority.clear();
        self.sent_bodies_by_tick.clear();
        self.nacked_resync_bodies.clear();
        self.received_ticks.clear();
        self.ack_queue.clear();
        self.highest_rx_tick = 0;
        self.has_rx = false;
    }

    fn process_tick(&mut self, slice: &ReplayTickSlice<'_>) {
        let net_tick = slice.net_tick;
        let dt_s = slice.dt_s;
        let bodies = slice.bodies;
        let first_active_tick = slice.first_active_tick;
        let part_updates = slice.part_updates;
        let bursts = slice.bursts;
        let occupancy = slice.occupancy;
        if let Some((ack_tick, ack_mask)) = self.ack_queue.pop_front() {
            self.encoder.on_ack(ack_tick, ack_mask);
            let ack_hdr = DownlinkRepairHeader {
                ack_tick,
                ack_mask,
                parts_mask: u64::MAX,
            };
            let mut done_ticks = Vec::new();
            for (&sent_t, sent_ids) in &self.sent_bodies_by_tick {
                if sent_t > ack_tick {
                    continue;
                }
                if !ack_hdr.acks_tick(sent_t) {
                    for &id in sent_ids {
                        self.nacked_resync_bodies.insert(id);
                    }
                }
                done_ticks.push(sent_t);
            }
            for t in done_ticks {
                self.sent_bodies_by_tick.remove(&t);
            }
        }

        let mut ranked: Vec<(f32, u16, BodyStateSample)> = bodies
            .iter()
            .map(|&(id, sample)| (sample.distance_to_point(self.pos), id, sample))
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

        let mut near_used = 0usize;
        let mut mid_used = 0usize;
        let mut due: Vec<(f32, f32, u16, BodyStateSample, bool)> = Vec::new();
        for &(dist, body_id, mut sample) in &ranked {
            if dist > AOI_FAR_MAX_M {
                continue;
            }
            let rate = if dist < AOI_NEAR_MAX_M && near_used < AOI_NEAR_COUNT {
                near_used += 1;
                AOI_NEAR_RATE
            } else if dist < AOI_MID_MAX_M && mid_used < AOI_MID_COUNT {
                mid_used += 1;
                AOI_MID_RATE
            } else {
                AOI_FAR_RATE
            };
            let entry = self.priority.entry(body_id).or_insert(0.0);
            *entry += rate;
            let scheduled = *entry >= 1.0;
            let eps = epsilon_m(dist);
            let (pred_err, grounded_changed) =
                self.encoder
                    .predicted_pose_error_m(net_tick, dt_s, body_id, &sample);
            let nacked_resync = self.nacked_resync_bodies.contains(&body_id);
            if nacked_resync || grounded_changed || pred_err > 0.85 * eps {
                if !scheduled {
                    if let Some((ay, ap)) = self.encoder.acked_or_pending_aim(body_id) {
                        sample.yaw = ay;
                        sample.pitch = ap;
                    }
                }
                let urgency = if nacked_resync {
                    1020.0
                } else {
                    10.0 + (pred_err / eps.max(1e-3)).min(1000.0)
                };
                due.push((urgency, dist, body_id, sample, scheduled));
            } else if scheduled {
                due.push((*entry, dist, body_id, sample, true));
            }
        }
        due.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then(a.1.total_cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });

        let selected: Vec<(u16, BodyStateSample, bool)> = due
            .iter()
            .take(MAX_BODIES_PER_TICK)
            .map(|&(_, _, id, sample, scheduled)| (id, sample, scheduled))
            .collect();
        let selected_samples: Vec<(u16, BodyStateSample)> = selected
            .iter()
            .map(|&(id, sample, _)| (id, sample))
            .collect();
        self.potential_body_updates += selected_samples.len() as u64;

        let max_codec_plain = V2_MAX_PLAINTEXT_LEN - DOWNLINK_REPAIR_HEADER_LEN;
        let mut encoded_count = selected_samples.len();
        let mut plaintext = Vec::new();
        let mut encoded_ok = false;
        let t_enc = Instant::now();
        loop {
            let mut try_enc = self.encoder.clone();
            let tick_input = Codec4TickInput {
                tick: net_tick,
                dt_s,
                observer_pos: self.pos,
                bodies: &selected_samples[..encoded_count],
                heat_updates: &[],
                part_updates,
                bursts,
                occupancy,
                force_resync: false,
            };
            if let Ok(n) = try_enc.encode_tick(&tick_input, &mut plaintext) {
                if n <= max_codec_plain {
                    self.encoder = try_enc;
                    encoded_ok = true;
                    break;
                }
            }
            if encoded_count == 0 {
                let tick_input_min = Codec4TickInput {
                    tick: net_tick,
                    dt_s,
                    observer_pos: self.pos,
                    bodies: &[],
                    heat_updates: &[],
                    part_updates: &[],
                    bursts: &[],
                    occupancy,
                    force_resync: false,
                };
                if self.encoder.encode_tick(&tick_input_min, &mut plaintext).is_ok() {
                    encoded_ok = true;
                }
                break;
            }
            encoded_count /= 2;
        }
        self.encode_s += t_enc.elapsed().as_secs_f64();

        if !encoded_ok {
            self.decode_errors += 1;
            return;
        }

        let mut sent_ids = Vec::with_capacity(encoded_count);
        for &(body_id, _, scheduled) in selected.iter().take(encoded_count) {
            sent_ids.push(body_id);
            self.nacked_resync_bodies.remove(&body_id);
            if scheduled {
                if let Some(p) = self.priority.get_mut(&body_id) {
                    *p = (*p - 1.0).max(0.0);
                }
            }
        }
        if !sent_ids.is_empty() {
            self.sent_bodies_by_tick.insert(net_tick, sent_ids);
        }

        let emitted_bodies = if plaintext.len() >= 10 {
            u64::from(u16::from_le_bytes([plaintext[4], plaintext[5]]))
        } else {
            0
        };
        let body_section_bytes = self.encoder.last_encoded_body_bytes as u64;

        self.emitted_body_records += emitted_bodies;
        self.wire2_body_bytes += body_section_bytes;
        let wire_bytes = (plaintext.len() + V2_ENVELOPE_OVERHEAD + DOWNLINK_REPAIR_HEADER_LEN) as u64;
        self.wire2_bytes += wire_bytes;
        self.packets_sent += 1;

        let dropped = self
            .channel
            .as_mut()
            .is_some_and(|ch| ch.step_drop());
        if dropped {
            self.packets_dropped += 1;
            self.decoder.step_unobserved_tick(net_tick, dt_s);
        } else {
            let t_dec = Instant::now();
            match self.decoder.decode_tick(dt_s, &plaintext) {
                Ok(_frame) => {
                    self.received_ticks.insert(net_tick, true);
                    if !self.has_rx || net_tick > self.highest_rx_tick {
                        self.highest_rx_tick = net_tick;
                        self.has_rx = true;
                    }
                    let ack_mask = DownlinkRepairHeader::ack_mask_from_predicate(
                        self.highest_rx_tick,
                        1,
                        |t| self.received_ticks.contains_key(&t),
                    );
                    self.ack_queue.push_back((self.highest_rx_tick, ack_mask));
                }
                Err(_) => {
                    self.decode_errors += 1;
                }
            }
            self.decode_s += t_dec.elapsed().as_secs_f64();
        }

        if net_tick >= 4 {
            for &(body_id, truth) in bodies {
                let first_tick = first_active_tick.get(&body_id).copied().unwrap_or(u32::MAX);
                if net_tick < first_tick.saturating_add(3) {
                    continue;
                }
                let dist = truth.distance_to_point(self.pos);
                if dist > AOI_FAR_MAX_M {
                    continue;
                }
                if self.decoder.has_decoded_pose(body_id) {
                    if let Some(pred) = self.decoder.predictors.get(&body_id) {
                        let err = f64::from(truth.position_error_m(&pred.last));
                        let eps = f64::from(epsilon_m(dist));
                        if dist < AOI_NEAR_MAX_M {
                            if err > self.max_err_near {
                                self.max_err_near = err;
                            }
                        } else if dist <= AOI_MID_MAX_M {
                            if err > self.max_err_mid {
                                self.max_err_mid = err;
                            }
                        } else if err > self.max_err_far {
                            self.max_err_far = err;
                        }
                        self.samples_checked += 1;
                        if err <= eps + 0.003 {
                            self.samples_within_eps += 1;
                        }
                    } else {
                        self.samples_checked += 1;
                    }
                } else {
                    self.samples_checked += 1;
                }
            }
        }
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let cfg = parse_args(args)?;
    let t_start = Instant::now();

    let mut files: Vec<StraceFile> = Vec::with_capacity(cfg.traces.len());
    for path in &cfg.traces {
        let raw = fs::read(path).map_err(|e| format!("failed to read trace {path}: {e}"))?;
        let parsed =
            decode_strace1(&raw).map_err(|e| format!("failed to decode trace {path}: {e:?}"))?;
        if parsed.ticks.is_empty() {
            return Err(format!("trace {path} contains 0 ticks"));
        }
        files.push(parsed);
    }

    let first_base_bodies = files[0].header.body_count as usize;
    let replicated = first_base_bodies < cfg.recipients;
    let observer_sample_count = cfg.recipients.clamp(1, 24);
    let observer_positions = generate_observers(observer_sample_count, cfg.observer_mode, cfg.seed);

    let mut observers: Vec<ObserverSimState> = observer_positions
        .iter()
        .enumerate()
        .map(|(i, &pos)| {
            ObserverSimState::new(pos, &cfg.loss, cfg.seed.wrapping_add((i as u64 + 1) * 7919))
        })
        .collect();

    let mut total_net_ticks = 0u64;
    let mut total_sim_seconds = 0.0f64;
    let mut raw32_total_bytes_per_client = 0u64;
    let mut swd1_total_bytes_per_client = 0u64;
    let mut occ_checks_total = 0u64;
    let mut occ_checks_matched = 0u64;

    let mut truth_occupancy: BTreeMap<u16, Bitboard64<Planar8x8>> = BTreeMap::new();

    for (file_idx, trace) in files.iter().enumerate() {
        if file_idx > 0 {
            for obs in &mut observers {
                obs.reset_for_new_trace();
            }
            truth_occupancy.clear();
        }
        let mut file_net_tick = 0u32;
        let mut first_active_tick: BTreeMap<u16, u32> = BTreeMap::new();
        let base_bodies = trace.header.body_count as usize;
        let offsets = generate_body_offsets(
            base_bodies,
            cfg.recipients,
            cfg.seed.wrapping_add(file_idx as u64 * 131),
        );
        let tick_rate = trace.header.tick_rate.max(30);
        let stride = (tick_rate / 30).max(1) as usize;
        let net_hz = (tick_rate as f64) / (stride as f64);
        let dt_s = (1.0 / net_hz) as f32;

        let mut sampled_bodies_for_swd1 = Vec::new();

        for (step_idx, tick) in trace.ticks.iter().step_by(stride).enumerate() {
            file_net_tick = file_net_tick.saturating_add(1);
            total_net_ticks += 1;
            total_sim_seconds += 1.0 / net_hz;

            let rep_bodies = replicate_tick_bodies(tick, &offsets);
            let active_ids: BTreeSet<u16> = rep_bodies.iter().map(|&(id, _)| id).collect();
            first_active_tick.retain(|id, _| active_ids.contains(id));
            for &(id, _) in &rep_bodies {
                first_active_tick.entry(id).or_insert(file_net_tick);
            }
            if step_idx < 20 {
                sampled_bodies_for_swd1.push(rep_bodies.clone());
            }

            let part_updates: Vec<(u16, u32)> = tick
                .part_damage
                .iter()
                .map(|d| (d.body, d.mask))
                .collect();
            let occ_updates: Vec<(u16, Bitboard64<Planar8x8>)> = tick
                .occupancy
                .iter()
                .map(|o| {
                    let bb = Bitboard64::<Planar8x8>::from_bits(o.bits);
                    truth_occupancy.insert(o.structure, bb);
                    (o.structure, bb)
                })
                .collect();

            raw32_total_bytes_per_client +=
                (cfg.recipients as u64) * 32 + (V2_ENVELOPE_OVERHEAD as u64);

            let tick_slice = ReplayTickSlice {
                net_tick: file_net_tick,
                dt_s,
                bodies: &rep_bodies,
                first_active_tick: &first_active_tick,
                part_updates: &part_updates,
                bursts: &tick.bursts,
                occupancy: &occ_updates,
            };
            for obs in &mut observers {
                obs.process_tick(&tick_slice);
            }
        }

        let flush_bodies = trace
            .ticks
            .last()
            .map(|t| replicate_tick_bodies(t, &offsets))
            .unwrap_or_default();
        let flush_occ: Vec<(u16, Bitboard64<Planar8x8>)> = truth_occupancy
            .iter()
            .map(|(&sid, &bb)| (sid, bb))
            .collect();
        for _ in 0..8 {
            file_net_tick = file_net_tick.saturating_add(1);
            let flush_slice = ReplayTickSlice {
                net_tick: file_net_tick,
                dt_s,
                bodies: &flush_bodies,
                first_active_tick: &first_active_tick,
                part_updates: &[],
                bursts: &[],
                occupancy: &flush_occ,
            };
            for obs in &mut observers {
                let saved_ch = obs.channel.take();
                obs.process_tick(&flush_slice);
                obs.channel = saved_ch;
            }
        }

        for obs in &observers {
            for (&sid, &truth_bb) in &truth_occupancy {
                occ_checks_total += 1;
                if obs.decoder.occupancy.get(&sid).copied() == Some(truth_bb) {
                    occ_checks_matched += 1;
                }
            }
        }

        let swd1_bytes_tick = if cfg.compare_swd1 {
            measure_swd1_bytes_per_tick(&sampled_bodies_for_swd1, cfg.recipients)
        } else {
            0.0
        };
        let trace_net_ticks = trace.ticks.iter().step_by(stride).count() as f64;
        swd1_total_bytes_per_client += (swd1_bytes_tick * trace_net_ticks).round() as u64;
    }

    let elapsed_ms = t_start.elapsed().as_secs_f64() * 1000.0;
    let sim_s = total_sim_seconds.max(1e-6);

    let raw32_kbps = (raw32_total_bytes_per_client as f64) / 1000.0 / sim_s;
    let swd1_kbps = (swd1_total_bytes_per_client as f64) / 1000.0 / sim_s;

    let mut wire2_kbps_per_obs: Vec<f64> = observers
        .iter()
        .map(|o| (o.wire2_bytes as f64) / 1000.0 / sim_s)
        .collect();
    wire2_kbps_per_obs.sort_by(|a, b| a.total_cmp(b));
    let wire2_kbps_median = median_f64(&wire2_kbps_per_obs);
    let wire2_kbps_p99 = percentile_sorted(&wire2_kbps_per_obs, 0.99);

    let total_wire2_bytes: u64 = observers.iter().map(|o| o.wire2_bytes).sum();
    let total_wire2_body_bytes: u64 = observers.iter().map(|o| o.wire2_body_bytes).sum();
    let total_emitted_records: u64 = observers.iter().map(|o| o.emitted_body_records).sum();
    let total_potential_updates: u64 = observers.iter().map(|o| o.potential_body_updates).sum();
    let total_decode_errors: u64 = observers.iter().map(|o| o.decode_errors).sum();
    let total_samples_checked: u64 = observers.iter().map(|o| o.samples_checked).sum();
    let total_samples_within_eps: u64 = observers.iter().map(|o| o.samples_within_eps).sum();
    let total_packets_sent: u64 = observers.iter().map(|o| o.packets_sent).sum();
    let total_packets_dropped: u64 = observers.iter().map(|o| o.packets_dropped).sum();

    let mean_bytes_per_active_body_update = if total_emitted_records > 0 {
        (total_wire2_body_bytes as f64) / (total_emitted_records as f64)
    } else {
        0.0
    };
    let update_rate_cut_pct = if total_potential_updates > 0 {
        (1.0 - (total_emitted_records as f64) / (total_potential_updates as f64)).clamp(0.0, 1.0)
            * 100.0
    } else {
        0.0
    };
    let occupancy_idempotent_pct = if occ_checks_total > 0 {
        (occ_checks_matched as f64) * 100.0 / (occ_checks_total as f64)
    } else {
        100.0
    };

    let max_err_by_ring_m = RingMaxError {
        near_lt_120m: observers
            .iter()
            .map(|o| o.max_err_near)
            .fold(0.0f64, f64::max),
        mid_120_350m: observers
            .iter()
            .map(|o| o.max_err_mid)
            .fold(0.0f64, f64::max),
        far_gt_350m: observers
            .iter()
            .map(|o| o.max_err_far)
            .fold(0.0f64, f64::max),
    };

    let (primary_median, primary_p99) = match cfg.primary_mode.as_str() {
        "raw32" => (raw32_kbps, raw32_kbps),
        "swd1" => (swd1_kbps, swd1_kbps),
        _ => (wire2_kbps_median, wire2_kbps_p99),
    };
    let reduction_vs_raw32 = if primary_median > 0.0 {
        raw32_kbps / primary_median
    } else {
        0.0
    };

    let mut comparisons = Vec::new();
    if cfg.compare_raw32 {
        comparisons.push(CodecCompareEntry {
            mode: "raw32".to_string(),
            per_client_kbps_median: raw32_kbps,
            per_client_kbps_p99: raw32_kbps,
            total_bytes: raw32_total_bytes_per_client,
        });
    }
    if cfg.compare_swd1 {
        comparisons.push(CodecCompareEntry {
            mode: "swd1".to_string(),
            per_client_kbps_median: swd1_kbps,
            per_client_kbps_p99: swd1_kbps,
            total_bytes: swd1_total_bytes_per_client,
        });
    }
    if cfg.compare_wire2 {
        comparisons.push(CodecCompareEntry {
            mode: "wire2".to_string(),
            per_client_kbps_median: wire2_kbps_median,
            per_client_kbps_p99: wire2_kbps_p99,
            total_bytes: total_wire2_bytes / (observers.len().max(1) as u64),
        });
    }

    let total_encode_s: f64 = observers.iter().map(|o| o.encode_s).sum();
    let total_decode_s: f64 = observers.iter().map(|o| o.decode_s).sum();
    let total_wall_s = (elapsed_ms / 1000.0).max(1e-9);
    let sim_core_s = (total_wall_s - total_encode_s - total_decode_s).max(0.0);
    let limiter_tag = if total_encode_s >= total_decode_s && total_encode_s >= sim_core_s {
        "encoder"
    } else if total_decode_s >= sim_core_s {
        "decoder"
    } else {
        "sim_core"
    };
    let enc_share_pct = (total_encode_s / total_wall_s) * 100.0;
    let sim_share_pct = (sim_core_s / total_wall_s) * 100.0;

    let mut report = NetbenchReport::new(
        "codec-replay",
        &cfg.scenario,
        &cfg.side,
        cfg.run_index,
        sim_s.round() as u64,
        0,
    );
    report.question1_limiter.limiter_tag = limiter_tag.to_string();
    report.question1_limiter.sim_busy_pct = sim_share_pct;
    report.question1_limiter.encoder_busy_mean_pct = enc_share_pct;
    report.question1_limiter.encoder_busy_max_pct = enc_share_pct;
    report.question1_limiter.cpu_thread_busy_pct = 100.0;

    report.question2_tuning.pacing_mode = "offline-trace".to_string();
    report.question2_tuning.worker_count = 1;
    report.question2_tuning.wire_version = 2;
    report.question2_tuning.repair_enabled = false;

    report.question3_limits.tx_bytes_per_s = primary_median * 1000.0;
    report.question3_limits.tx_datagrams_per_s = (total_net_ticks as f64) / sim_s;
    report.question3_limits.ops_per_s = if elapsed_ms > 0.0 {
        (total_potential_updates as f64) / (elapsed_ms / 1000.0)
    } else {
        0.0
    };

    report.question4_errors.decode_errors = total_decode_errors;
    report.question4_errors.injected_loss_pct = cfg.loss.theoretical_loss_pct();
    report.question4_errors.measured_loss_pct = if total_packets_sent > 0 {
        (total_packets_dropped as f64) * 100.0 / (total_packets_sent as f64)
    } else {
        0.0
    };

    report.question6_assumptions.per_client_downlink_kbps_median = primary_median;
    report.question6_assumptions.per_client_downlink_kbps_p99 = primary_p99;
    report.question6_assumptions.synthetic_body_replication = replicated;
    if replicated {
        report.question6_assumptions.notes.push(format!(
            "synthetic body replication enabled: replicated {first_base_bodies} trace bodies to {} recipients across 2.0 x 2.0 km field with seeded offsets (seed={})",
            cfg.recipients, cfg.seed
        ));
    }
    report.question6_assumptions.notes.push(format!(
        "evaluated {} observers (mode={:?}) across {} trace file(s) and {} net ticks; accuracy checked against epsilon_m(dist) + 0.003 m (2.79 mm 3D half-step of 20-bit XZ / 16-bit Y Codec4 escape pose)",
        observers.len(),
        cfg.observer_mode,
        files.len(),
        total_net_ticks
    ));

    report.question7_happened.datagrams_sent = total_packets_sent;
    report.question7_happened.datagrams_received = total_packets_sent.saturating_sub(total_packets_dropped);
    report.question7_happened.ticks_stepped = total_net_ticks;
    report.question7_happened.ticks_published = total_net_ticks;
    report.question7_happened.ticks_applied = total_packets_sent.saturating_sub(total_packets_dropped);
    report.question7_happened.reconstruction_samples_checked = total_samples_checked;
    report.question7_happened.reconstruction_within_eps = total_samples_within_eps;
    report.question7_happened.reconstruction_within_eps_pct = if total_samples_checked > 0 {
        (total_samples_within_eps as f64) * 100.0 / (total_samples_checked as f64)
    } else {
        0.0
    };
    report.question7_happened.encoded_bytes_consumed = total_wire2_bytes;
    report.question7_happened.occupancy_idempotent_pct = occupancy_idempotent_pct;

    report.codec_replay = Some(CodecReplayMetrics {
        per_client_kbps_median: primary_median,
        per_client_kbps_p99: primary_p99,
        reduction_vs_raw32,
        mean_bytes_per_active_body_update,
        update_rate_cut_pct,
        max_err_by_ring_m,
        decode_errors: total_decode_errors,
        occupancy_idempotent_pct,
        elapsed_ms,
        raw32_kbps_median: raw32_kbps,
        swd1_kbps_median: swd1_kbps,
        wire2_kbps_median,
        comparisons,
    });

    report.finalize_and_write(cfg.report.as_deref())
}
