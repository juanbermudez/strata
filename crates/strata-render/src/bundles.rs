//! Static environment `RenderBundle` cache (`[SPEC-ORG-36]` §4).

use wgpu as gpu;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BundleInvalidationKey {
    pub surface_size: [u32; 2],
    pub device_gen: u64,
    pub scene_gen: u64,
}

#[derive(Default)]
pub struct EnvBundleCache {
    cached: Option<(BundleInvalidationKey, gpu::RenderBundle)>,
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
        self.cached = None;
        self.generation = self.generation.saturating_add(1);
    }

    /// Check before replay each frame. Drop stale commands immediately so
    /// replay remains safe even if recording the replacement is deferred.
    pub fn needs_rerecord(&mut self, key: BundleInvalidationKey) -> bool {
        if self
            .cached
            .as_ref()
            .is_some_and(|(stored, _)| *stored != key)
        {
            self.invalidate();
        }
        self.cached.is_none()
    }

    pub fn store(&mut self, key: BundleInvalidationKey, bundle: gpu::RenderBundle) {
        self.cached = Some((key, bundle));
    }

    pub fn bundle(&self) -> Option<&gpu::RenderBundle> {
        self.cached.as_ref().map(|(_, bundle)| bundle)
    }

    pub fn replay(&self, pass: &mut gpu::RenderPass<'_>) -> bool {
        if let Some(bundle) = self.bundle() {
            pass.execute_bundles(core::iter::once(bundle));
            true
        } else {
            false
        }
    }
}
