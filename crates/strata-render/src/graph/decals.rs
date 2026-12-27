use super::*;

const PER_CELL: u32 = 16;
const CELLS: u64 = (CLUSTER_DIMS[0] * CLUSTER_DIMS[1] * CLUSTER_DIMS[2]) as u64;
const RECORDS: u64 = size_of::<ClusterGridUniform48B>() as u64;
const INDICES: u64 = RECORDS + CELLS * size_of::<ClusterRecord8B>() as u64;

/// Camera-specific lookup for the opaque pass. Other cameras bind a zero count.
pub(super) struct DecalGrid {
    cpu: Mutex<Option<ClusteredLightGrid>>,
    active: g::Buffer,
    empty: g::Buffer,
    pub(super) boxes: g::Buffer,
}

impl DecalGrid {
    pub fn new(d: &g::Device) -> Self {
        let storage = |label, size| {
            d.create_buffer(&g::BufferDescriptor {
                label: Some(label),
                size,
                usage: g::BufferUsages::STORAGE | g::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            cpu: Mutex::default(),
            active: storage("surface grid", INDICES + CELLS * PER_CELL as u64 * 4),
            empty: storage("empty surface grid", INDICES + 16),
            boxes: storage(
                "surface boxes",
                (MAX_CLUSTERED_DECALS * size_of::<ClusterDecal64B>()) as u64,
            ),
        }
    }

    pub fn grid(&self, active: bool) -> g::BindingResource<'_> {
        if active { &self.active } else { &self.empty }.as_entire_binding()
    }

    pub fn upload(
        &self,
        q: &g::Queue,
        c: &CameraDesc,
        size: [u32; 2],
        decals: &[ClusterDecal64B],
    ) -> Result<bool, String> {
        if decals.is_empty() {
            return Ok(false);
        }
        let cfg = ClusterGridConfig {
            near: c.near,
            far: c.far,
            max_lights_per_cluster: PER_CELL,
            ..Default::default()
        };
        let mut cache = self.cpu.lock().unwrap();
        if cache.as_ref().is_none_or(|grid| *grid.config() != cfg) {
            *cache = Some(ClusteredLightGrid::new(cfg).map_err(|e| format!("surface grid {e:?}"))?);
        }
        let grid = cache.as_mut().unwrap();
        let stats = grid.assign_decals(c, decals);
        if stats.assignments == 0 {
            return Ok(false);
        }
        let mut header = grid.uniform([0.; 2], size.map(|v| v as f32));
        header.dims[3] = stats.accepted_decals;
        q.write_buffer(&self.active, 0, bytemuck::bytes_of(&header));
        q.write_buffer(
            &self.active,
            RECORDS,
            bytemuck::cast_slice(grid.decal_records()),
        );
        q.write_buffer(
            &self.active,
            INDICES,
            bytemuck::cast_slice(grid.decal_indices()),
        );
        q.write_buffer(&self.boxes, 0, bytemuck::cast_slice(grid.decals_gpu()));
        Ok(true)
    }
}
