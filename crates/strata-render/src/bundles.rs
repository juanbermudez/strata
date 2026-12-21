//! Static environment `RenderBundle` cache (`[SPEC-ORG-36]` §4).

use wgpu as gpu;

#[derive(Default)]
pub struct EnvBundleCache {
    bundle: Option<gpu::RenderBundle>,
    generation: u64,
}

impl EnvBundleCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn invalidate(&mut self) {
        self.bundle = None;
        self.generation = self.generation.saturating_add(1);
    }

    pub fn bundle(&self) -> Option<&gpu::RenderBundle> {
        self.bundle.as_ref()
    }

    pub fn replay(&self, pass: &mut gpu::RenderPass<'_>) -> bool {
        if let Some(bundle) = &self.bundle {
            pass.execute_bundles(core::iter::once(bundle));
            true
        } else {
            false
        }
    }
}
