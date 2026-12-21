//! Boot-critical and incremental pipeline warm-up registry (`[SPEC-ORG-36]` §4).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WarmupEntry {
    pub name: &'static str,
    pub priority: u8,
    pub ready: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WarmupQueue {
    entries: Vec<WarmupEntry>,
}

impl WarmupQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_boot_pipeline(&mut self, name: &'static str, priority: u8) {
        if self.entries.iter().any(|e| e.name == name) {
            return;
        }
        self.entries.push(WarmupEntry {
            name,
            priority,
            ready: false,
        });
        self.entries.sort_by_key(|e| (e.priority, e.name));
    }

    pub fn entries(&self) -> &[WarmupEntry] {
        &self.entries
    }

    pub fn ready_count(&self) -> u32 {
        self.entries.iter().filter(|e| e.ready).count() as u32
    }

    pub fn total_count(&self) -> u32 {
        self.entries.len() as u32
    }
}

pub fn register_boot_pipeline(queue: &mut WarmupQueue, name: &'static str, priority: u8) {
    queue.register_boot_pipeline(name, priority);
}
