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
const AOI_NEAR_COUNT: usize = 16;
const AOI_MID_COUNT: usize = 32;
const AOI_NEAR_RATE: f32 = 1.0;
const AOI_MID_RATE: f32 = 0.5;
const AOI_FAR_RATE: f32 = 5.0 / 30.0;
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

fn distance_to_observer(sample: &BodyStateSample, obs: [f32; 3]) -> f32 {
    let dx = sample.x - obs[0];
    let dy = sample.y - obs[1];
    let dz = sample.z - obs[2];
    sqrt_f32(dx * dx + dy * dy + dz * dz)
}

fn encode_recipient(
    recipient: &mut EncoderRecipient,
    bodies: &[(u16, BodyStateSample)],
    tick: u32,
    dt_s: f32,
) -> Option<EncodedRecipientDatagram> {
    let mut ranked: Vec<(f32, u16, BodyStateSample)> = bodies
        .iter()
        .map(|&(id, sample)| (distance_to_observer(&sample, recipient.observer_pos), id, sample))
        .collect();
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut near_used = 0usize;
    let mut mid_used = 0usize;
    let mut due: Vec<(f32, f32, u16, BodyStateSample)> = Vec::new();

    for &(dist, body_id, sample) in &ranked {
        let rate = if dist < AOI_NEAR_MAX_M && near_used < AOI_NEAR_COUNT {
            near_used += 1;
            AOI_NEAR_RATE
        } else if dist < AOI_MID_MAX_M && mid_used < AOI_MID_COUNT {
            mid_used += 1;
            AOI_MID_RATE
        } else if dist <= AOI_FAR_MAX_M {
            AOI_FAR_RATE
        } else {
            0.0
        };

        if rate <= 0.0 {
            continue;
        }

        let entry = recipient.priority.entry(body_id).or_insert(0.0);
        *entry += rate;
        if *entry >= 1.0 {
            due.push((*entry, dist, body_id, sample));
        }
    }

    due.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });

    let mut selected: Vec<(u16, BodyStateSample)> = due
        .iter()
        .take(MAX_BODIES_PER_DATAGRAM)
        .map(|&(_, _, id, sample)| (id, sample))
        .collect();

    let mut plaintext = Vec::new();
    let mut encoded_count = selected.len();
    loop {
        let mut session_try = recipient.codec4.clone();
        let tick_input = Codec4TickInput {
            tick,
            dt_s,
            observer_pos: recipient.observer_pos,
            bodies: &selected[..encoded_count],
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

    selected.truncate(encoded_count);
    for &(body_id, _) in &selected {
        if let Some(p) = recipient.priority.get_mut(&body_id) {
            *p = (*p - 1.0).max(0.0);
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
