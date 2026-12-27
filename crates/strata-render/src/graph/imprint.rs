use super::*;
use crate::imprint::{rebuild, visible, GroundMark};
use std::sync::Arc;

pub(super) struct ImprintMesh {
    marks: Vec<GroundMark>,
    pub mesh: Mesh,
    pub channels: Vec<[u8; 4]>,
}

impl Mesh {
    pub(super) fn imprinted(
        &self,
        device: &g::Device,
        eye: Vec3,
        marks: &[GroundMark],
    ) -> Result<Option<Arc<ImprintMesh>>, String> {
        let marks = visible(marks, eye);
        if marks.is_empty() {
            return Ok(None);
        }
        let mut cache = self.imprint.lock().unwrap();
        if cache.as_ref().is_none_or(|entry| entry.marks != marks) {
            let (mesh, channels) = rebuild(&self.source.lock().unwrap(), &marks);
            *cache = Some(Arc::new(ImprintMesh {
                marks,
                mesh: mesh_buffer(device, mesh, self.material)?,
                channels,
            }));
        }
        Ok(cache.clone())
    }
}
