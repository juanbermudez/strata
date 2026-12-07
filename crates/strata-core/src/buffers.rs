use crate::{math::*, Mat3x4, Vec3};
#[repr(C, align(16))]
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FxEvent32B {
    pub kind: u8,
    pub material: u8,
    pub sub_id: u16,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub dir_x: f32,
    pub dir_y: f32,
    pub dir_z: f32,
    pub intensity: f32,
}

const _: () = assert!(core::mem::size_of::<FxEvent32B>() == 32);

impl FxEvent32B {
    pub fn new(kind: u8, sub_id: u16, material: u8, pos: Vec3, dir: Vec3, intensity: f32) -> Self {
        Self {
            kind,
            sub_id,
            material,
            pos_x: pos.x,
            pos_y: pos.y,
            pos_z: pos.z,
            dir_x: dir.x,
            dir_y: dir.y,
            dir_z: dir.z,
            intensity,
        }
    }
}

#[repr(C, align(16))]
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PoseInstance80B {
    pub row0: [f32; 4],
    pub row1: [f32; 4],
    pub row2: [f32; 4],

    pub meta0: [f32; 4],

    pub meta1: [f32; 4],
}

const _: () = assert!(core::mem::size_of::<PoseInstance80B>() == 80);

impl PoseInstance80B {
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn from_mat(
        mat: &Mat3x4,
        mesh_id: u16,
        damage_01: f32,
        thermal_heat_01: f32,
        hit_flash_01: f32,
        coat_wear_01: f32,
        burn_flags: u16,
        entity_packed: f32,
        scar_01: f32,
    ) -> Self {
        Self {
            row0: mat.row0(),
            row1: mat.row1(),
            row2: mat.row2(),
            meta0: [mesh_id as f32, damage_01, thermal_heat_01, hit_flash_01],
            meta1: [coat_wear_01, burn_flags as f32, entity_packed, scar_01],
        }
    }
}

#[derive(Clone, Debug)]
pub struct FxEventRing<const MAX_FX_EVENTS: usize> {
    pub events: [FxEvent32B; MAX_FX_EVENTS],
    pub len: usize,
    pub dropped: u32,
}

impl<const MAX_FX_EVENTS: usize> Default for FxEventRing<MAX_FX_EVENTS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const MAX_FX_EVENTS: usize> FxEventRing<MAX_FX_EVENTS> {
    pub fn new() -> Self {
        Self {
            events: [FxEvent32B::default(); MAX_FX_EVENTS],
            len: 0,
            dropped: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, ev: FxEvent32B) {
        if self.len < MAX_FX_EVENTS {
            self.events[self.len] = ev;
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[FxEvent32B] {
        &self.events[..self.len]
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }
}

#[derive(Clone, Debug)]
pub struct PoseBuffer<const MAX_POSE_INSTANCES: usize, const MAX_MESH_IDS: usize> {
    pub raw: [PoseInstance80B; MAX_POSE_INSTANCES],
    pub sorted: [PoseInstance80B; MAX_POSE_INSTANCES],
    pub count: usize,

    pub mesh_ranges: [[u32; 2]; MAX_MESH_IDS],
}

impl<const MAX_POSE_INSTANCES: usize, const MAX_MESH_IDS: usize> Default
    for PoseBuffer<MAX_POSE_INSTANCES, MAX_MESH_IDS>
{
    fn default() -> Self {
        Self::new()
    }
}

impl<const MAX_POSE_INSTANCES: usize, const MAX_MESH_IDS: usize>
    PoseBuffer<MAX_POSE_INSTANCES, MAX_MESH_IDS>
{
    pub fn new() -> Self {
        Self {
            raw: [PoseInstance80B::default(); MAX_POSE_INSTANCES],
            sorted: [PoseInstance80B::default(); MAX_POSE_INSTANCES],
            count: 0,
            mesh_ranges: [[0; 2]; MAX_MESH_IDS],
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.count = 0;
        self.mesh_ranges.fill([0; 2]);
    }

    #[inline]
    pub fn push(&mut self, inst: PoseInstance80B) {
        self.try_push(inst);
    }

    /// Returns false when this buffer has no room for another pose.
    pub fn try_push(&mut self, inst: PoseInstance80B) -> bool {
        if MAX_MESH_IDS == 0 || self.count >= MAX_POSE_INSTANCES {
            return false;
        }
        self.raw[self.count] = inst;
        self.count += 1;
        true
    }

    pub fn sorted_slice(&self) -> &[PoseInstance80B] {
        &self.sorted[..self.count]
    }

    pub fn finalize_sorted(&mut self) {
        if MAX_MESH_IDS == 0 {
            return;
        }
        let mut counts = [0u32; MAX_MESH_IDS];
        for i in 0..self.count {
            let mid = (self.raw[i].meta0[0] as usize).min(MAX_MESH_IDS - 1);
            counts[mid] += 1;
        }
        let mut offsets = [0u32; MAX_MESH_IDS];
        let mut cursor = 0u32;
        for m in 0..MAX_MESH_IDS {
            offsets[m] = cursor;
            self.mesh_ranges[m][0] = cursor;
            self.mesh_ranges[m][1] = counts[m];
            cursor += counts[m];
        }
        for i in 0..self.count {
            let mid = (self.raw[i].meta0[0] as usize).min(MAX_MESH_IDS - 1);
            let dst = offsets[mid] as usize;
            if dst < MAX_POSE_INSTANCES {
                self.sorted[dst] = self.raw[i];
                offsets[mid] += 1;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_segment_gl(
        &mut self,
        p_a: Vec3,
        p_b: Vec3,
        radius: f32,
        mesh_id: u16,
        damage_01: f32,
        thermal_01: f32,
        entity_packed: f32,
    ) {
        let delta = p_b - p_a;
        let len = max_f32(0.05, delta.len());
        let y_axis = delta.scale(1.0 / len);
        let ref_v = if clamp_f32(y_axis.y, -1.0, 1.0) > 0.92 || y_axis.y < -0.92 {
            Vec3::new(1.0, 0.0, 0.0)
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let x_axis = ref_v.cross(y_axis).normalize_or_zero();
        let z_axis = x_axis.cross(y_axis).normalize_or_zero();
        let mid = p_a.lerp(p_b, 0.5);
        let mat = Mat3x4::from_basis_pos_scale(
            x_axis,
            y_axis,
            z_axis,
            mid,
            Vec3::new(radius, min_f32(len, 6.0), radius),
        );
        self.push(PoseInstance80B::from_mat(
            &mat,
            mesh_id,
            damage_01,
            thermal_01,
            0.0,
            0.0,
            0,
            entity_packed,
            0.0,
        ));
    }

    #[inline]
    pub fn len_ok(&self) -> bool {
        let mut s = 0usize;
        for m in 0..MAX_MESH_IDS {
            s += self.mesh_ranges[m][1] as usize;
        }
        s == self.count && sqrt_f32(self.count as f32).is_finite()
    }
}

const _: () = {
    assert!(core::mem::align_of::<FxEvent32B>() == 16);
    assert!(core::mem::align_of::<PoseInstance80B>() == 16);
    assert!(core::mem::offset_of!(PoseInstance80B, meta1) == 64);
    assert!(core::mem::offset_of!(FxEvent32B, intensity) == 28);
};

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(offset_of!(PoseInstance80B, row0) == 0 && offset_of!(PoseInstance80B, row1) == 16);
    assert!(offset_of!(PoseInstance80B, row2) == 32 && offset_of!(PoseInstance80B, meta0) == 48);
    assert!(
        offset_of!(FxEvent32B, sub_id) == 2
            && offset_of!(FxEvent32B, pos_x) == 4
            && offset_of!(FxEvent32B, dir_x) == 16
    );
    assert!(size_of::<crate::EntityDelta24B>() == 24 && size_of::<crate::BuildingState16B>() == 16);
};
