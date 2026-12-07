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
        let drag = exp_f32(-0.35 * dt);
        let mut active = 0usize;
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

            b.vel.y -= 15.5 * dt;
            b.vel = b.vel.scale(drag);
            b.pos = b.pos + b.vel.scale(dt);
            b.rot = b.rot.integrate_ang_vel(b.ang_vel, dt);

            let surf = terrain.sample_terrain(b.pos.x, b.pos.z);
            let floor_y = surf.height_m + 0.16 * b.scale;
            if b.pos.y <= floor_y {
                b.pos.y = floor_y;
                let vn = b.vel.dot(surf.normal);
                if vn < -1.1 {
                    let v_n = surf.normal.scale(vn);
                    let v_t = b.vel - v_n;
                    b.vel = v_t.scale(0.62) - v_n.scale(b.restitution);
                    b.ang_vel = b.ang_vel.scale(0.65);
                    if b.bounces < 3 {
                        b.bounces += 1;
                        let gl_p = b.pos.sim_to_gl();
                        let gl_n = surf.normal.sim_to_gl();
                        fx_out.push(FxEvent32B {
                            kind: bounce_kind,
                            material: surf.material,
                            sub_id: b.mesh_id,
                            pos_x: gl_p.x,
                            pos_y: gl_p.y,
                            pos_z: gl_p.z,
                            dir_x: gl_n.x,
                            dir_y: gl_n.y,
                            dir_z: gl_n.z,
                            intensity: clamp_f32(-vn / 14.0, 0.2, 1.0),
                        });
                    }
                } else {
                    b.vel.x *= 0.72;
                    b.vel.z *= 0.72;
                    b.vel.y = 0.0;
                    b.ang_vel = b.ang_vel.scale(0.75);
                }
            }
        }
        self.active_count = active;
    }
}
