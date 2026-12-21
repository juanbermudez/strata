//! Boot-critical and incremental pipeline warm-up registry (`[SPEC-ORG-36]` §4).

pub const BOOT_CRITICAL_PIPELINES: [&str; 8] = [
    "deform",
    "depth_prepass",
    "pbr_opaque",
    "organic_skin",
    "organic_fur_base",
    "organic_card",
    "organic_card_core",
    "ui_scene",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WarmupEntry {
    pub name: &'static str,
    pub priority: u8,
    pub ready: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WarmupProgress {
    pub ready_boot: u32,
    pub total_boot: u32,
    pub ready_optional: u32,
    pub total_optional: u32,
}

impl WarmupProgress {
    pub fn boot_complete(&self) -> bool {
        self.ready_boot == self.total_boot
    }
}

#[derive(Clone, Debug)]
pub struct WarmupQueue {
    boot: Vec<WarmupEntry>,
    optional: Vec<WarmupEntry>,
}

impl Default for WarmupQueue {
    fn default() -> Self {
        let boot = BOOT_CRITICAL_PIPELINES
            .iter()
            .enumerate()
            .map(|(i, &name)| WarmupEntry {
                name,
                priority: i as u8,
                ready: false,
            })
            .collect();
        Self {
            boot,
            optional: Vec::new(),
        }
    }
}

impl WarmupQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_boot_pipeline(&mut self, name: &'static str, priority: u8) {
        if self.boot.iter().any(|e| e.name == name) {
            return;
        }
        let ready = self
            .optional
            .iter()
            .position(|e| e.name == name)
            .is_some_and(|i| self.optional.remove(i).ready);
        self.boot.push(WarmupEntry {
            name,
            priority,
            ready,
        });
        self.boot.sort_by_key(|e| (e.priority, e.name));
    }

    pub fn register_optional_pipeline(&mut self, name: &'static str, priority: u8) {
        if self
            .boot
            .iter()
            .chain(&self.optional)
            .any(|e| e.name == name)
        {
            return;
        }
        self.optional.push(WarmupEntry {
            name,
            priority,
            ready: false,
        });
        self.optional
            .sort_by_key(|e| (!e.ready, e.priority, e.name));
    }

    /// Boot registry in execution order.
    pub fn entries(&self) -> &[WarmupEntry] {
        &self.boot
    }

    pub fn ready_count(&self) -> u32 {
        self.boot.iter().filter(|e| e.ready).count() as u32
    }

    pub fn total_count(&self) -> u32 {
        self.boot.len() as u32
    }

    pub fn progress(&self) -> WarmupProgress {
        WarmupProgress {
            ready_boot: self.ready_count(),
            total_boot: self.total_count(),
            ready_optional: self.optional.iter().filter(|e| e.ready).count() as u32,
            total_optional: self.optional.len() as u32,
        }
    }

    pub fn step_boot_warmup(&mut self) -> Option<&'static str> {
        let entry = self.boot.iter_mut().find(|e| !e.ready)?;
        entry.ready = true;
        Some(entry.name)
    }

    /// Return this frame's optional work in priority order after boot.
    pub fn step_optional_warmup(&mut self, budget: u8) -> &[WarmupEntry] {
        let progress = self.progress();
        if !progress.boot_complete() {
            return &[];
        }
        let start = progress.ready_optional as usize;
        let end = self
            .optional
            .len()
            .min(start + usize::from(budget.clamp(1, 2)));
        let batch = &mut self.optional[start..end];
        for entry in &mut *batch {
            entry.ready = true;
        }
        batch
    }
}

pub fn register_boot_pipeline(queue: &mut WarmupQueue, name: &'static str, priority: u8) {
    queue.register_boot_pipeline(name, priority);
}
