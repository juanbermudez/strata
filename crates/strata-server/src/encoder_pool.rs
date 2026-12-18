use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use strata_core::math::sqrt_f32;
use strata_core::Vec3;
use strata_net::codec4::{BodyStateSample, Codec4Session, Codec4TickInput};
use strata_net::wire::MAX_DATAGRAM_LEN;
use strata_net::wire_v2::{seal_v2_datagram, NonceDirection, V2PacketKind};
use strata_world::{
    CharacterComponent, CharacterRuntime, Transform3D, Velocity3D, WorldSnapshot,
};

const MAX_POOL_WORKERS: usize = 8;
const AOI_NEAR_MAX_M: f32 = 120.0;
const AOI_MID_MAX_M: f32 = 350.0;
const AOI_FAR_MAX_M: f32 = 1200.0;
const AOI_FAR_MAX_SQ_M2: f32 = AOI_FAR_MAX_M * AOI_FAR_MAX_M;
const PRIORITY_FLAT_CAP: usize = 1024;
const AOI_NEAR_COUNT: usize = 12;
const AOI_MID_COUNT: usize = 24;
const AOI_NEAR_RATE: f32 = 4.0 / 30.0;
const AOI_MID_RATE: f32 = 1.5 / 30.0;
const AOI_FAR_RATE: f32 = 0.5 / 30.0;
const MAX_BODIES_PER_DATAGRAM: usize = 48;

#[derive(Clone, Debug, Default)]
pub struct EncoderPoolConfig {
    pub workers: usize,
}

#[derive(Clone, Debug)]
pub struct EncoderRecipient {
    pub conn_id: u32,
    pub observer_pos: [f32; 3],
    pub tx_key: [u8; 32],
    pub tx_dir: NonceDirection,
    pub next_pn: u64,
    pub codec4: Codec4Session,
    pub priority: BTreeMap<u16, f32>,
    priority_flat: Vec<f32>,
}

impl EncoderRecipient {
    pub fn new(conn_id: u32, observer_pos: [f32; 3], tx_key: [u8; 32]) -> Self {
        Self {
            conn_id,
            observer_pos,
            tx_key,
            tx_dir: NonceDirection::ServerToClient,
            next_pn: 1,
            codec4: Codec4Session::new(300),
            priority: BTreeMap::new(),
            priority_flat: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedRecipientDatagram {
    pub conn_id: u32,
    pub tick: u32,
    pub pn: u64,
    pub body_count: usize,
    pub datagram: Vec<u8>,
}

struct WorkerJob {
    snapshot: Arc<WorldSnapshot>,
    tick: u32,
    dt_s: f32,
    reply_tx: mpsc::Sender<(usize, Vec<EncodedRecipientDatagram>)>,
}

pub struct EncoderPool {
    workers: usize,
    snapshot_clones: Arc<AtomicU64>,
    snapshot_handoffs: Arc<AtomicU64>,
    buckets: Vec<Arc<Mutex<Vec<EncoderRecipient>>>>,
    job_txs: Vec<Option<mpsc::Sender<WorkerJob>>>,
    handles: Vec<thread::JoinHandle<()>>,
    next_bucket: AtomicU64,
}

fn extract_world_bodies(snapshot: &WorldSnapshot) -> Vec<(u16, BodyStateSample)> {
    let world = snapshot.world();
    let chars = world.column::<CharacterComponent>();
    let transforms = world.column::<Transform3D>();
    let velocities = world.column::<Velocity3D>();
    let runtimes = world.column::<CharacterRuntime>();
    let intents = world.body_intents();

    let mut bodies = Vec::new();
    for (idx, _ch) in chars.iter() {
        let Some(tr) = transforms.get(idx) else {
            continue;
        };
        let Ok(body_id) = u16::try_from(idx) else {
            continue;
        };
        let vel = velocities.get(idx).map_or(Vec3::ZERO, |v| v.lin);
        let grounded = runtimes.get(idx).is_some_and(|rt| rt.grounded);
        let aim = intents.get(idx).map_or([0.0, 0.0], |bi| bi.aim_yaw_pitch);
        bodies.push((
            body_id,
            BodyStateSample {
                x: tr.pos.x,
                y: tr.pos.y,
                z: tr.pos.z,
                vx: vel.x,
                vz: vel.z,
                yaw: aim[0],
                pitch: aim[1],
                grounded,
            },
        ));
    }
    bodies
}

fn distance_sq_to_observer(sample: &BodyStateSample, obs: [f32; 3]) -> f32 {
    let dx = sample.x - obs[0];
    let dy = sample.y - obs[1];
    let dz = sample.z - obs[2];
    dx * dx + dy * dy + dz * dz
}

fn add_recipient_priority(recipient: &mut EncoderRecipient, body_id: u16, rate: f32) -> f32 {
    let idx = usize::from(body_id);
    if idx < PRIORITY_FLAT_CAP && recipient.priority.is_empty() {
        if recipient.priority_flat.is_empty() {
            recipient.priority_flat.resize(PRIORITY_FLAT_CAP, 0.0);
        }
        let val = recipient.priority_flat[idx] + rate;
        recipient.priority_flat[idx] = val;
        return val;
    }
    let entry = recipient.priority.entry(body_id).or_insert(0.0);
    *entry += rate;
    *entry
}

fn consume_recipient_priority(recipient: &mut EncoderRecipient, body_id: u16) {
    let idx = usize::from(body_id);
    if idx < PRIORITY_FLAT_CAP && recipient.priority.is_empty() {
        if let Some(slot) = recipient.priority_flat.get_mut(idx) {
            *slot = (*slot - 1.0).max(0.0);
        }
        return;
    }
    if let Some(p) = recipient.priority.get_mut(&body_id) {
        *p = (*p - 1.0).max(0.0);
    }
}

fn encode_recipient(
    recipient: &mut EncoderRecipient,
    bodies: &[(u16, BodyStateSample)],
    tick: u32,
    dt_s: f32,
) -> Option<EncodedRecipientDatagram> {
    let mut ranked: Vec<(f32, u16, BodyStateSample)> = bodies
        .iter()
        .filter_map(|&(id, sample)| {
            let dist_sq = distance_sq_to_observer(&sample, recipient.observer_pos);
            if dist_sq <= AOI_FAR_MAX_SQ_M2 {
                Some((sqrt_f32(dist_sq), id, sample))
            } else {
                None
            }
        })
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut near_used = 0usize;
    let mut mid_used = 0usize;
    let mut due: Vec<(f32, f32, u16, BodyStateSample, bool)> = Vec::new();

    for &(dist, body_id, mut sample) in &ranked {
        let rate = if dist < AOI_NEAR_MAX_M && near_used < AOI_NEAR_COUNT {
            near_used += 1;
            AOI_NEAR_RATE
        } else if dist < AOI_MID_MAX_M && mid_used < AOI_MID_COUNT {
            mid_used += 1;
            AOI_MID_RATE
        } else {
            AOI_FAR_RATE
        };

        let prio = add_recipient_priority(recipient, body_id, rate);
        let scheduled = prio >= 1.0;

        let eps = strata_net::codec4::epsilon_m(dist);
        let (pred_err, grounded_changed) =
            recipient
                .codec4
                .predicted_pose_error_cached(tick, dt_s, body_id, &sample);
        if grounded_changed || pred_err > eps {
            if !scheduled {
                if let Some((ay, ap)) = recipient.codec4.acked_or_pending_aim_cached(body_id) {
                    sample.yaw = ay;
                    sample.pitch = ap;
                }
            }
            let urgency = 10.0 + (pred_err / eps.max(1e-3)).min(1000.0);
            due.push((urgency, dist, body_id, sample, scheduled));
        } else if scheduled {
            due.push((prio, dist, body_id, sample, true));
        }
    }

    due.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });

    let selected: Vec<(u16, BodyStateSample, bool)> = due
        .iter()
        .take(MAX_BODIES_PER_DATAGRAM)
        .map(|&(_, _, id, sample, scheduled)| (id, sample, scheduled))
        .collect();
    let selected_samples: Vec<(u16, BodyStateSample)> = selected
        .iter()
        .map(|&(id, sample, _)| (id, sample))
        .collect();

    let mut plaintext = Vec::new();
    let mut encoded_count = selected_samples.len();
    if 10 + encoded_count * 22 <= strata_net::wire_v2::V2_MAX_PLAINTEXT_LEN {
        let tick_input = Codec4TickInput {
            tick,
            dt_s,
            observer_pos: recipient.observer_pos,
            bodies: &selected_samples[..encoded_count],
            heat_updates: &[],
            part_updates: &[],
            bursts: &[],
            occupancy: &[],
            force_resync: false,
        };
        if recipient.codec4.encode_tick(&tick_input, &mut plaintext).is_err() {
            return None;
        }
    } else {
        loop {
            let mut session_try = recipient.codec4.clone();
            let tick_input = Codec4TickInput {
                tick,
                dt_s,
                observer_pos: recipient.observer_pos,
                bodies: &selected_samples[..encoded_count],
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: false,
            };
            if session_try.encode_tick(&tick_input, &mut plaintext).is_ok() {
                recipient.codec4 = session_try;
                break;
            }
            if encoded_count == 0 {
                return None;
            }
            encoded_count /= 2;
        }
    }

    for &(body_id, _, scheduled) in selected.iter().take(encoded_count) {
        if scheduled {
            consume_recipient_priority(recipient, body_id);
        }
    }

    let pn = recipient.next_pn;
    let mut datagram = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Bundle,
        recipient.conn_id,
        pn,
        recipient.tx_dir,
        &recipient.tx_key,
        &plaintext,
        &mut datagram,
    )
    .ok()?;
    if datagram.len() > MAX_DATAGRAM_LEN {
        return None;
    }
    recipient.next_pn = recipient.next_pn.saturating_add(1);

    Some(EncodedRecipientDatagram {
        conn_id: recipient.conn_id,
        tick,
        pn,
        body_count: encoded_count,
        datagram,
    })
}

fn encode_bucket(
    bucket: &Mutex<Vec<EncoderRecipient>>,
    snapshot: &WorldSnapshot,
    tick: u32,
    dt_s: f32,
) -> Vec<EncodedRecipientDatagram> {
    let Ok(mut recipients) = bucket.lock() else {
        return Vec::new();
    };
    if recipients.is_empty() {
        return Vec::new();
    }
    let bodies = extract_world_bodies(snapshot);
    let mut out = Vec::with_capacity(recipients.len());
    for recipient in recipients.iter_mut() {
        if let Some(dgram) = encode_recipient(recipient, &bodies, tick, dt_s) {
            out.push(dgram);
        }
    }
    out
}

impl EncoderPool {
    pub fn new(workers: usize) -> Self {
        Self::from_config(EncoderPoolConfig { workers })
    }

    pub fn from_config(config: EncoderPoolConfig) -> Self {
        let workers = config.workers.min(MAX_POOL_WORKERS);
        let bucket_count = workers.max(1);
        let mut buckets = Vec::with_capacity(bucket_count);
        for _ in 0..bucket_count {
            buckets.push(Arc::new(Mutex::new(Vec::new())));
        }

        let mut job_txs = Vec::with_capacity(workers);
        let mut handles = Vec::with_capacity(workers);
        for bucket in buckets.iter().take(workers) {
            let (tx, rx) = mpsc::channel::<WorkerJob>();
            let worker_bucket = Arc::clone(bucket);
            let handle = thread::spawn(move || {
                while let Ok(job) = rx.recv() {
                    let seen_ptr = Arc::as_ptr(&job.snapshot) as usize;
                    let out = encode_bucket(&worker_bucket, &job.snapshot, job.tick, job.dt_s);
                    let _ = job.reply_tx.send((seen_ptr, out));
                }
            });
            job_txs.push(Some(tx));
            handles.push(handle);
        }

        Self {
            workers,
            snapshot_clones: Arc::new(AtomicU64::new(0)),
            snapshot_handoffs: Arc::new(AtomicU64::new(0)),
            buckets,
            job_txs,
            handles,
            next_bucket: AtomicU64::new(0),
        }
    }

    pub fn worker_count(&self) -> usize {
        self.workers
    }

    pub fn snapshot_clone_count(&self) -> u64 {
        self.snapshot_clones.load(Ordering::Relaxed)
    }

    pub fn snapshot_handoffs_last_tick(&self) -> u64 {
        self.snapshot_handoffs.load(Ordering::Relaxed)
    }

    pub fn register_recipient(&self, recipient: EncoderRecipient) {
        let idx = (self.next_bucket.fetch_add(1, Ordering::Relaxed) as usize) % self.buckets.len();
        if let Ok(mut guard) = self.buckets[idx].lock() {
            guard.push(recipient);
        }
    }

    pub fn update_observer(&self, conn_id: u32, observer_pos: [f32; 3]) -> bool {
        for bucket in &self.buckets {
            if let Ok(mut guard) = bucket.lock() {
                if let Some(r) = guard.iter_mut().find(|r| r.conn_id == conn_id) {
                    r.observer_pos = observer_pos;
                    return true;
                }
            }
        }
        false
    }

    pub fn ack_recipient(&self, conn_id: u32, ack_tick: u32, ack_mask: u32) -> bool {
        for bucket in &self.buckets {
            if let Ok(mut guard) = bucket.lock() {
                if let Some(r) = guard.iter_mut().find(|r| r.conn_id == conn_id) {
                    r.codec4.on_ack(ack_tick, ack_mask);
                    return true;
                }
            }
        }
        false
    }

    pub fn recipient_count(&self) -> usize {
        let mut total = 0usize;
        for bucket in &self.buckets {
            if let Ok(guard) = bucket.lock() {
                total += guard.len();
            }
        }
        total
    }

    pub fn encode_tick(
        &self,
        snapshot: Arc<WorldSnapshot>,
        tick: u32,
        dt_s: f32,
    ) -> Vec<EncodedRecipientDatagram> {
        self.snapshot_handoffs.store(0, Ordering::Relaxed);
        if self.workers == 0 {
            let mut out = encode_bucket(&self.buckets[0], &snapshot, tick, dt_s);
            out.sort_by_key(|d| d.conn_id);
            return out;
        }

        let expected_ptr = Arc::as_ptr(&snapshot) as usize;
        let (reply_tx, reply_rx) = mpsc::channel();
        let mut dispatched = 0usize;
        for tx in self.job_txs.iter().flatten() {
            let job = WorkerJob {
                snapshot: Arc::clone(&snapshot),
                tick,
                dt_s,
                reply_tx: reply_tx.clone(),
            };
            if tx.send(job).is_ok() {
                dispatched += 1;
            }
        }
        drop(reply_tx);

        let mut all = Vec::new();
        for _ in 0..dispatched {
            if let Ok((seen_ptr, batch)) = reply_rx.recv() {
                self.snapshot_handoffs.fetch_add(1, Ordering::Relaxed);
                if seen_ptr != expected_ptr {
                    self.snapshot_clones.fetch_add(1, Ordering::Relaxed);
                }
                all.extend(batch);
            }
        }
        all.sort_by_key(|d| d.conn_id);
        all
    }
}

impl Drop for EncoderPool {
    fn drop(&mut self) {
        for tx in &mut self.job_txs {
            tx.take();
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strata_net::codec4::epsilon_m;
    use strata_net::wire_v2::{open_v2_datagram, PacketNumberWindow, SessionKeys};
    use strata_world::scene::{
        CharacterDoc, ColliderDoc, ComponentSet, EntityRecord, ShapeKind, TransformDoc,
    };
    use strata_world::{BodyIntent, EntityId, SceneDoc, TickInputs, World};

    #[test]
    fn aoi_pose_preemption_128_walkers_accuracy_and_bandwidth() {
        const WALKER_COUNT: usize = 128;
        const NET_DT_S: f32 = 1.0 / 30.0;
        const BOOTSTRAP_NET_TICKS: u32 = 6;

        let mut doc = SceneDoc::new("aoi_accuracy_128");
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

        for idx in 0..WALKER_COUNT {
            let band = idx % 3;
            let radius = match band {
                0 => 18.0 + (idx as f32) * 0.45,
                1 => 145.0 + (idx as f32) * 0.85,
                _ => 380.0 + (idx as f32) * 1.9,
            }
            .min(920.0);
            let angle = (idx as f32) * 0.618_033_9 * std::f32::consts::TAU;
            let x = radius * angle.cos();
            let z = radius * angle.sin();
            doc.entities.insert(
                format!("walker_{idx:03}"),
                EntityRecord {
                    parent: None,
                    tags: Vec::new(),
                    components: ComponentSet {
                        transform: Some(TransformDoc {
                            pos: [x, 0.9001, z],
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
                            move_speed: 4.0,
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

        let mut world = World::from_scene(&doc).expect("world");
        let walker_entities: Vec<EntityId> = (0..WALKER_COUNT)
            .map(|idx| {
                let key = format!("walker_{idx:03}");
                world.entity_by_key(&key).expect("walker entity")
            })
            .collect();

        let conn_id = 42u32;
        let keys = SessionKeys::from_psk(&[0x42u8; 32], &[0x24u8; 16], conn_id);
        let pool = EncoderPool::new(0);
        pool.register_recipient(EncoderRecipient::new(conn_id, [0.0, 0.9, 0.0], keys.s2c));

        let mut rx_window = PacketNumberWindow::new();
        let mut rx_session = Codec4Session::new(300);
        let mut plain = Vec::new();
        let mut pending_ack: Option<u32> = None;

        let mut total_samples = 0u64;
        let mut within_eps_samples = 0u64;
        let mut total_bytes = 0usize;
        let mut jumps_triggered = 0u64;
        let mut airborne_samples = 0u64;

        for sim_tick in 1u64..=240 {
            let mut inputs = TickInputs::new();
            for (idx, &entity) in walker_entities.iter().enumerate() {
                let angle = (sim_tick as f32) * 0.015 + (idx as f32) * 0.17;
                let jump = (sim_tick + (idx as u64) * 151) % 2400 == 30;
                if jump {
                    jumps_triggered += 1;
                }
                inputs = inputs.with_body_intent(
                    entity,
                    BodyIntent {
                        move_xz: [angle.cos() * 2.0, angle.sin() * 2.0],
                        aim_yaw_pitch: [angle.sin() * 0.99, 0.0],
                        jump,
                        buttons: u16::from(jump),
                    },
                );
            }
            world.step(&inputs).expect("step");

            if sim_tick % 2 != 0 {
                continue;
            }
            let net_tick = (sim_tick / 2) as u32;

            if let Some(ack_t) = pending_ack.take() {
                pool.ack_recipient(conn_id, ack_t, u32::MAX);
            }

            let snap = Arc::new(world.snapshot());
            let truth_bodies = extract_world_bodies(&snap);
            let observer_pos = truth_bodies
                .iter()
                .find(|&&(id, _)| id == walker_entities[0].index() as u16)
                .map(|&(_, s)| [s.x, s.y, s.z])
                .expect("walker 0");
            assert!(pool.update_observer(conn_id, observer_pos));

            let dgrams = pool.encode_tick(Arc::clone(&snap), net_tick, NET_DT_S);
            if let Some(dg) = dgrams.first() {
                if net_tick > BOOTSTRAP_NET_TICKS {
                    total_bytes += dg.datagram.len();
                }
                let hdr = open_v2_datagram(
                    &dg.datagram,
                    NonceDirection::ServerToClient,
                    &keys.s2c,
                    &mut rx_window,
                    &mut plain,
                )
                .expect("open v2 datagram");
                assert_eq!(hdr.kind, V2PacketKind::Bundle);
                let frame = rx_session
                    .decode_tick(NET_DT_S, &plain)
                    .expect("decode codec4");
                assert_eq!(frame.tick, net_tick);
                pending_ack = Some(net_tick);
            } else {
                rx_session.step_unobserved_tick(net_tick, NET_DT_S);
            }

            if net_tick > BOOTSTRAP_NET_TICKS {
                for &(body_id, truth) in &truth_bodies {
                    let dist = truth.distance_to_point(observer_pos);
                    if dist > AOI_FAR_MAX_M {
                        continue;
                    }
                    total_samples += 1;
                    if !truth.grounded {
                        airborne_samples += 1;
                    }
                    if let Some(pred) = rx_session.predictors.get(&body_id) {
                        let err = pred.last.position_error_m(&truth);
                        let eps = epsilon_m(dist);
                        if err <= eps + 0.003 {
                            within_eps_samples += 1;
                        }
                    }
                }
            }
        }

        assert!(jumps_triggered > 0);
        assert!(airborne_samples > 0);
        assert!(total_samples > 10_000);
        let accuracy_pct = (within_eps_samples as f64) * 100.0 / (total_samples as f64);
        let downlink_kbps = (total_bytes as f64) / 1000.0 / 3.8;
        assert!(
            accuracy_pct >= 99.9,
            "reconstruction accuracy {accuracy_pct:.3}% ({within_eps_samples}/{total_samples}) < 99.9% (downlink {downlink_kbps:.3} KB/s)"
        );
        assert!(
            downlink_kbps <= 4.7,
            "downlink rate {downlink_kbps:.3} KB/s > 4.7 KB/s (accuracy {accuracy_pct:.3}%)"
        );
    }
}
