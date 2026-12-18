use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use strata_world::WorldSnapshot;

#[derive(Clone, Debug)]
pub struct EncoderPoolConfig {
    pub workers: usize,
}

pub struct EncoderPool {
    workers: usize,
    snapshot_clones: Arc<AtomicU64>,
}

impl EncoderPool {
    pub fn new(workers: usize) -> Self {
        Self {
            workers,
            snapshot_clones: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn worker_count(&self) -> usize {
        self.workers
    }

    pub fn snapshot_clone_count(&self) -> u64 {
        self.snapshot_clones.load(Ordering::Relaxed)
    }

    pub fn publish_tick(&self, _snapshot: Arc<WorldSnapshot>) {}
}
