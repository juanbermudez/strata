use crate::TerrainField;
use strata_core::{math::*, FxEvent32B, FxEventRing, Quat, Vec3};
#[derive(Copy, Clone, Debug, Default)]
pub struct DebrisBody {
    pub active: bool,
    pub mesh_id: u16,
    pub burning: bool,
    pub pos: Vec3,
    pub vel: Vec3,
    pub rot: Quat,
    pub ang_vel: Vec3,
    pub scale: f32,
    pub restitution: f32,
    pub age: f32,
    pub max_age: f32,
    pub bounces: u8,
}

impl DebrisBody {
    pub fn is_sleeping(&self, terrain: &TerrainField) -> bool {
        self.active
            && self.vel == Vec3::ZERO
            && self.ang_vel == Vec3::ZERO
            && (self.pos.y - terrain.sample_height(self.pos.x, self.pos.z) - 0.16 * self.scale)
                .abs()
                <= 0.0001
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DebrisSurface {
    pub impact_retention: f32,
    pub resting_retention: f32,
    pub restitution_scale: f32,
}

impl Default for DebrisSurface {
    fn default() -> Self {
        Self {
            impact_retention: 0.62,
            resting_retention: 0.72,
            restitution_scale: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DebrisPool<const MAX_DEBRIS: usize> {
    pub bodies: [DebrisBody; MAX_DEBRIS],
    pub cursor: usize,
    pub active_count: usize,
}

impl<const MAX_DEBRIS: usize> Default for DebrisPool<MAX_DEBRIS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const MAX_DEBRIS: usize> DebrisPool<MAX_DEBRIS> {
    pub fn new() -> Self {
        Self {
            bodies: [DebrisBody::default(); MAX_DEBRIS],
            cursor: 0,
            active_count: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        &mut self,
        mesh_id: u16,
        pos_sim: Vec3,
        vel_sim: Vec3,
        ang_vel: Vec3,
        scale: f32,
        restitution: f32,
        max_age: f32,
        burning: bool,
    ) {
        if MAX_DEBRIS == 0 {
            return;
        }
        let slot = self.cursor % MAX_DEBRIS;
        self.cursor = self.cursor.wrapping_add(1);
        if !self.bodies[slot].active {
            self.active_count += 1;
        }
        self.bodies[slot] = DebrisBody {
            active: true,
            mesh_id,
            burning,
            pos: pos_sim,
            vel: vel_sim,
            rot: Quat::IDENTITY,
            ang_vel,
            scale: clamp_f32(scale, 0.25, 3.0),
            restitution: clamp_f32(restitution, 0.15, 0.55),
            age: 0.0,
            max_age: clamp_f32(max_age, 1.5, 10.0),
            bounces: 0,
        };
    }

    pub fn step<const M: usize>(
        &mut self,
        dt: f32,
        terrain: &TerrainField,
        fx_out: &mut FxEventRing<M>,
        bounce_kind: u8,
    ) {
        self.step_contacts(
            dt,
            terrain,
            fx_out,
            bounce_kind,
            |_| DebrisSurface::default(),
            Vec3::sim_to_gl,
        );
    }

    /// Integrates debris and emits contact events in the terrain's coordinate frame.
    pub fn step_with_materials<const M: usize>(
        &mut self,
        dt: f32,
        terrain: &TerrainField,
        fx_out: &mut FxEventRing<M>,
        bounce_kind: u8,
        surface: impl Fn(u8) -> DebrisSurface,
    ) {
        self.step_contacts(dt, terrain, fx_out, bounce_kind, surface, |v| v);
    }

    fn step_contacts<const M: usize>(
        &mut self,
        dt: f32,
        terrain: &TerrainField,
        fx_out: &mut FxEventRing<M>,
        bounce_kind: u8,
        surface: impl Fn(u8) -> DebrisSurface,
        event_frame: impl Fn(Vec3) -> Vec3,
    ) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let drag = exp_f32(-0.35 * dt);
        let mut active = 0;
        for b in &mut self.bodies {
            if !b.active {
                continue;
            }
            b.age += dt;
            if b.age >= b.max_age {
                b.active = false;
                continue;
            }
            active += 1;
            if b.is_sleeping(terrain) {
                continue;
            }

            b.vel.y -= 15.5 * dt;
            b.vel = b.vel.scale(drag);
            let start = b.pos;
            b.pos = b.pos + b.vel.scale(dt);
            b.rot = b.rot.integrate_ang_vel(b.ang_vel, dt);

            let radius = 0.16 * b.scale;
            let vertical = Vec3::new(0.0, radius, 0.0);
            if start.y > terrain.sample_height(start.x, start.z) + radius + 0.0001 {
                if let Some((_, hit, _)) = terrain.sweep_segment(start - vertical, b.pos - vertical)
                {
                    b.pos = hit + vertical;
                }
            }
            let surf = terrain.sample_terrain(b.pos.x, b.pos.z);
            let floor_y = surf.height_m + radius;
            if b.pos.y > floor_y + 0.0001 {
                continue;
            }

            b.pos.y = floor_y;
            let response = surface(surf.material);
            let vn = b.vel.dot(surf.normal);
            let tangential = b.vel - surf.normal.scale(vn);
            if vn < -1.1 {
                let restitution = (b.restitution * response.restitution_scale).clamp(0.0, 1.0);
                b.vel = tangential.scale(response.impact_retention.clamp(0.0, 1.0))
                    - surf.normal.scale(vn * restitution);
                b.ang_vel = b.ang_vel.scale(0.65);
                if b.bounces < 3 {
                    b.bounces += 1;
                    fx_out.push(FxEvent32B::new(
                        bounce_kind,
                        b.mesh_id,
                        surf.material,
                        event_frame(b.pos),
                        event_frame(surf.normal),
                        clamp_f32(-vn / 14.0, 0.2, 1.0),
                    ));
                }
            } else {
                let retention = response.resting_retention.clamp(0.0, 1.0);
                b.vel.x *= retention;
                b.vel.z *= retention;
                b.vel.y = 0.0;
                b.ang_vel = b.ang_vel.scale(0.75);
                if b.vel.len_sq() <= 0.0025 && b.ang_vel.len_sq() <= 0.0025 {
                    b.vel = Vec3::ZERO;
                    b.ang_vel = Vec3::ZERO;
                }
            }
        }
        self.active_count = active;
    }
}
