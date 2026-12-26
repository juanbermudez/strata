#![no_std]
extern crate alloc;
use core::f32::consts::PI;
use strata_physics::{ObstacleRegistry, TerrainField};

use strata_core::math::{
    abs_f32, atan2_f32, clamp_f32, cos_f32, exp_f32, lerp_angle_f32, lerp_f32, max_f32, min_f32, pow_f32,
    sin_f32, smootherstep_f32, smoothstep_f32, sqrt_f32, wrap_angle_f32,
};
use strata_core::{Mat3x4, Quat, Vec3};

#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum FootMode {
    #[default]
    Planted = 0,
    PreSwingTransfer = 1,
    Swinging = 2,
    Airborne = 3,
    Disabled = 4,
}

impl FootMode {
    pub fn support_load(self) -> f32 {
        match self {
            Self::Planted => 1.0,
            Self::PreSwingTransfer => 0.5,
            _ => 0.0,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct LegRigSpec {
    pub hip_fwd_m: f32,
    pub hip_up_m: f32,
    pub hip_lat_m: f32,
    pub l1_thigh_m: f32,
    pub l2_shin_m: f32,
    pub sole_offset_m: f32,
    pub stand_waist_y_m: f32,
    pub crouch_drop_m: f32,

    /// Where the knee goes. 0 folds it back, halfway between the way the body and the foot face.
    /// 1 folds it up. 2 folds it straight back from the body, for a hip that only swings and rolls.
    pub pole_mode: u8,
    pub stance_bias_fwd_m: f32,
    pub foot_radius_m: f32,
    pub toe_front_len_m: f32,
    pub toe_back_len_m: f32,
    pub max_step_height_m: f32,
    pub max_stride_reach_m: f32,

    /// How far outside its hip each foot stands. Zero puts it straight below.
    pub foot_out_m: f32,
    pub travel: LegTravel,
}

/// How far a leg can fold and straighten, when more than its two links decide that. A zero is no
/// limit.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct LegTravel {
    /// Shortest and longest hip to ankle.
    pub shortest_m: f32,
    pub longest_m: f32,
    /// Highest the knee may rise above the hip, for hips tucked under the body.
    pub knee_over_hip_m: f32,
    /// Closest a swinging foot may pass the planted one, centre to centre.
    pub pass_m: f32,
}

impl LegTravel {
    pub const FREE: Self = Self {
        shortest_m: 0.0,
        longest_m: 0.0,
        knee_over_hip_m: 0.0,
        pass_m: 0.0,
    };
}

impl LegRigSpec {
    /// From the middle of the chassis out to the line one foot walks on.
    pub fn track_m(&self) -> f32 {
        self.hip_lat_m + self.foot_out_m
    }
}

/// Which way a foot faces, flat on its ground and tipped by its pitch. Render space.
struct FootAxes {
    right: Vec3,
    flat_fwd: Vec3,
    flat_up: Vec3,
    fwd: Vec3,
    up: Vec3,
}

impl FootAxes {
    fn new(normal: Vec3, body_fwd: Vec3, yaw: f32, pitch: f32) -> Self {
        let n = if normal.len_sq() > 0.1 {
            normal.normalize_or_zero()
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let f0 = Vec3::new(cos_f32(yaw), 0.0, sin_f32(yaw));
        let mut flat_fwd = f0.project_onto_plane(n).normalize_or_zero();
        if flat_fwd == Vec3::ZERO {
            flat_fwd = body_fwd.project_onto_plane(n).normalize_or_zero();
            if flat_fwd == Vec3::ZERO {
                flat_fwd = n
                    .least_aligned_axis()
                    .project_onto_plane(n)
                    .normalize_or_zero();
            }
        }
        let right = flat_fwd.cross(n).normalize_or_zero();
        let flat_up = right.cross(flat_fwd).normalize_or_zero();
        let tip = Quat::from_axis_angle(right, -pitch);
        Self {
            right,
            flat_fwd,
            flat_up,
            fwd: tip.rotate_vec3(flat_fwd).normalize_or_zero(),
            up: tip.rotate_vec3(flat_up).normalize_or_zero(),
        }
    }
}

/// Closest two feet may stand, centre to centre across the body: two soles and
/// over half a metre of clear ground, and never so wide that a narrow rig has to splay. A wide rig
/// keeps a wider gap, or its trailing foot would close up past the middle of the body.
pub fn min_foot_gap_m(rig: &LegRigSpec) -> f32 {
    let clear = max_f32(2.0 * rig.foot_radius_m + 0.60, 1.375 * rig.track_m());
    min_f32(clear, 1.5 * rig.track_m())
}

#[derive(Copy, Clone, Debug)]
pub struct FootState {
    pub mode: FootMode,

    pub world_pos: Vec3,
    pub world_normal: Vec3,
    pub surface_mat: u8,
    pub foot_yaw: f32,

    pub foot_pitch: f32,
    pub foot_pitch_vel: f32,
    pub foot_roll: f32,
    pub heel_lift_m: f32,

    pub toe_front_ang: f32,
    pub toe_front_vel: f32,

    pub toe_back_ang: f32,
    pub toe_back_vel: f32,

    pub start_pos: Vec3,
    pub target_pos: Vec3,
    pub target_normal: Vec3,
    pub start_yaw: f32,
    pub target_yaw: f32,
    pub start_pitch: f32,
    pub swing_t: f32,
    pub swing_duration: f32,
    pub arc_clearance_m: f32,
    pub planted_time: f32,
    pub foot_vel: Vec3,
}

impl Default for FootState {
    fn default() -> Self {
        Self {
            mode: FootMode::Planted,
            world_pos: Vec3::ZERO,
            world_normal: Vec3::new(0.0, 1.0, 0.0),
            surface_mat: 0,
            foot_yaw: 0.0,
            foot_pitch: 0.0,
            foot_pitch_vel: 0.0,
            foot_roll: 0.0,
            heel_lift_m: 0.0,
            toe_front_ang: 0.0,
            toe_front_vel: 0.0,
            toe_back_ang: 0.0,
            toe_back_vel: 0.0,
            start_pos: Vec3::ZERO,
            target_pos: Vec3::ZERO,
            target_normal: Vec3::new(0.0, 1.0, 0.0),
            start_yaw: 0.0,
            target_yaw: 0.0,
            start_pitch: 0.0,
            swing_t: 0.0,
            swing_duration: 0.48,
            arc_clearance_m: 0.95,
            planted_time: 0.25,
            foot_vel: Vec3::ZERO,
        }
    }
}

impl FootState {
    /// Where the ankle sits over this foot, in the same space as `world_pos`.
    pub fn ankle(&self, body_fwd: Vec3, rig: &LegRigSpec) -> Vec3 {
        let up = FootAxes::new(
            self.world_normal.sim_to_gl(),
            body_fwd.sim_to_gl(),
            self.foot_yaw,
            self.foot_pitch,
        )
        .up;
        self.world_pos
            + up.sim_to_gl().scale(rig.sole_offset_m)
            + Vec3::new(0.0, self.heel_lift_m, 0.0)
    }

    /// Bends a swing around the planted foot. A sharp turn puts that foot right on the straight
    /// line, and the swinging leg would pass through the planted one.
    fn pass_around(&mut self, planted: Vec3, along: f32, room_m: f32) {
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
        let path = flat(self.target_pos - self.start_pos).normalize_or_zero();
        if room_m <= 0.0 || path == Vec3::ZERO {
            return;
        }
        let from = flat(self.start_pos - planted).len();
        let to = flat(self.target_pos - planted).len();
        let room = min_f32(room_m, lerp_f32(from, to, along));
        let aside = Vec3::new(-path.z, 0.0, path.x);
        let off = flat(self.world_pos - planted);
        let (ahead, beside) = (off.dot(path), off.dot(aside));
        let need = sqrt_f32(max_f32(0.0, room * room - ahead * ahead));
        if abs_f32(beside) < need {
            let side = if beside < 0.0 { -1.0 } else { 1.0 };
            self.world_pos = self.world_pos + aside.scale(side * need - beside);
        }
    }

    /// Lowers a lifted foot until its leg folds no further than it can. The ground comes first, so
    /// a foot never goes through it.
    fn keep_travel(&mut self, hip: Vec3, ground_y: f32, body_fwd: Vec3, rig: &LegRigSpec) {
        let LegTravel {
            shortest_m,
            knee_over_hip_m,
            ..
        } = rig.travel;
        let ankle = self.ankle(body_fwd, rig);
        let mut over = 0.0;
        if shortest_m > 0.0 {
            let (dx, dz) = (ankle.x - hip.x, ankle.z - hip.z);
            let drop = shortest_m * shortest_m - dx * dx - dz * dz;
            over = max_f32(0.0, ankle.y - (hip.y - sqrt_f32(max_f32(0.0, drop))));
        }
        if knee_over_hip_m > 0.0 {
            let (upper, lower) = (rig.l1_thigh_m, rig.l2_shin_m);
            for _ in 0..8 {
                let at = ankle - Vec3::new(0.0, over, 0.0);
                let leg = solve_two_link(hip, at, -body_fwd, body_fwd, upper, lower);
                let high = leg.knee.y - hip.y - knee_over_hip_m;
                if high < 1e-3 {
                    break;
                }
                over += high;
            }
        }
        if over > 0.0 {
            self.world_pos.y = max_f32(self.world_pos.y - over, ground_y);
            self.foot_vel.y = min_f32(self.foot_vel.y, 0.0);
        }
    }
}

#[derive(Copy, Clone, Debug, Default)]
pub struct GaitTransferState {
    pub active: bool,
    pub swing_leg_idx: u8,
    pub t: f32,
    pub duration: f32,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct BipedalGaitState {
    pub legs: [FootState; 2],
    pub transfer: GaitTransferState,
    pub step_parity: u8,
    pub active_swing_speed: f32,
    pub leg_servo_speed_rad_s: f32,
    pub initialized: bool,
}

#[derive(Copy, Clone, Debug)]
pub struct FootPlantEvent {
    pub leg_idx: u8,
    pub intensity: f32,
    pub pos_sim: Vec3,
    pub normal_sim: Vec3,
    pub surface_mat: u8,
    pub move_sign: f32,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct GaitTickOutput {
    pub planted: Option<FootPlantEvent>,
    pub lifted_leg: Option<u8>,
}

#[inline]
pub fn sim_heading_basis(yaw: f32) -> (Vec3, Vec3) {
    let cy = cos_f32(yaw);
    let sy = sin_f32(yaw);
    let fwd = Vec3::new(cy, 0.0, -sy);
    let right = Vec3::new(-sy, 0.0, -cy);
    (fwd, right)
}

impl BipedalGaitState {
    pub fn suspension_contacts(
        &self,
        origin: Vec3,
        yaw: f32,
        rig: &LegRigSpec,
    ) -> [SuspensionContact; 2] {
        let (fwd, right) = sim_heading_basis(yaw);
        core::array::from_fn(|i| {
            let forward = rig.hip_fwd_m;
            let lateral = if i == 0 {
                -rig.hip_lat_m
            } else {
                rig.hip_lat_m
            };
            let side = if i == 0 { -1.0 } else { 1.0 };
            let hip = origin + fwd.scale(forward) + right.scale(lateral + side * rig.foot_out_m);
            let foot = self.legs[i].world_pos - Vec3::new(0.0, origin.y, 0.0);
            let rest_length = rig.stand_waist_y_m + rig.hip_up_m - rig.sole_offset_m;
            SuspensionContact::from_leg(
                forward,
                lateral,
                foot,
                hip,
                rest_length,
                self.legs[i].mode.support_load(),
            )
        })
    }

    pub fn reset_standing(
        &mut self,
        x: f32,
        z: f32,
        heading_yaw: f32,
        rig: &LegRigSpec,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
    ) {
        let (fwd, right) = sim_heading_basis(heading_yaw);
        for i in 0..2 {
            let side = if i == 0 { -1.0 } else { 1.0 };
            let bias_fwd = if i == 0 {
                -rig.stance_bias_fwd_m * 0.75
            } else {
                rig.stance_bias_fwd_m
            };
            let fx = x + right.x * (side * rig.track_m()) + fwd.x * (rig.hip_fwd_m + bias_fwd);
            let fz = z + right.z * (side * rig.track_m()) + fwd.z * (rig.hip_fwd_m + bias_fwd);
            let (fx, fz) =
                obstacles.project_outside_solids(fx, fz, rig.foot_radius_m, rig.max_step_height_m);
            let surf =
                obstacles.sample_surface(terrain, fx, fz, rig.foot_radius_m, rig.max_step_height_m);
            self.legs[i] = FootState {
                mode: FootMode::Planted,
                world_pos: Vec3::new(fx, surf.height_m, fz),
                world_normal: surf.normal,
                surface_mat: surf.material,
                foot_yaw: heading_yaw,
                planted_time: 0.30,
                start_pos: Vec3::new(fx, surf.height_m, fz),
                target_pos: Vec3::new(fx, surf.height_m, fz),
                target_normal: surf.normal,
                start_yaw: heading_yaw,
                target_yaw: heading_yaw,
                ..FootState::default()
            };
        }
        self.transfer = GaitTransferState::default();
        self.step_parity = 0;
        self.active_swing_speed = 0.0;
        self.leg_servo_speed_rad_s = 0.0;
        self.initialized = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        chassis_x: f32,
        chassis_z: f32,
        vx: f32,
        vz: f32,
        heading_yaw: f32,
        yaw_rate: f32,
        load_ratio: f32,
        w_eff: f32,
        d_leg_l: f32,
        d_leg_r: f32,
        immobile: bool,
        dt_frame: f32,
        rig: &LegRigSpec,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
    ) -> GaitTickOutput {
        self.step_with_support(
            chassis_x,
            rig.stand_waist_y_m,
            0.0,
            chassis_z,
            vx,
            vz,
            heading_yaw,
            yaw_rate,
            load_ratio,
            w_eff,
            d_leg_l,
            d_leg_r,
            immobile,
            0.0,
            rig.stand_waist_y_m - rig.sole_offset_m + rig.hip_up_m,
            dt_frame,
            rig,
            terrain,
            obstacles,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step_with_support(
        &mut self,
        chassis_x: f32,
        waist_world_y: f32,
        vy: f32,
        chassis_z: f32,
        vx: f32,
        vz: f32,
        heading_yaw: f32,
        yaw_rate: f32,
        load_ratio: f32,
        w_eff: f32,
        d_leg_l: f32,
        d_leg_r: f32,
        immobile: bool,
        tow_tau: f32,
        l_nom: f32,
        dt_frame: f32,
        rig: &LegRigSpec,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
    ) -> GaitTickOutput {
        if !self.initialized {
            self.reset_standing(chassis_x, chassis_z, heading_yaw, rig, terrain, obstacles);
        }

        if !dt_frame.is_finite() || dt_frame <= 0.0 {
            return GaitTickOutput::default();
        }

        let mut out = GaitTickOutput::default();
        let sub_dt = dt_frame * 0.5;
        for _ in 0..2 {
            let sub_out = self.step_substep(
                chassis_x,
                waist_world_y,
                vy,
                chassis_z,
                vx,
                vz,
                heading_yaw,
                yaw_rate,
                load_ratio,
                w_eff,
                d_leg_l,
                d_leg_r,
                immobile,
                tow_tau,
                l_nom,
                sub_dt,
                rig,
                terrain,
                obstacles,
            );
            if sub_out.planted.is_some() {
                out.planted = sub_out.planted;
            }
            if sub_out.lifted_leg.is_some() {
                out.lifted_leg = sub_out.lifted_leg;
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn step_substep(
        &mut self,
        chassis_x: f32,
        waist_world_y: f32,
        vy: f32,
        chassis_z: f32,
        vx: f32,
        vz: f32,
        heading_yaw: f32,
        yaw_rate: f32,
        load_ratio: f32,
        w_eff: f32,
        d_leg_l: f32,
        d_leg_r: f32,
        immobile: bool,
        tow_tau: f32,
        l_nom: f32,
        dt: f32,
        rig: &LegRigSpec,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
    ) -> GaitTickOutput {
        let mut out = GaitTickOutput::default();
        let (fwd, right) = sim_heading_basis(heading_yaw);
        let tau = clamp_f32(tow_tau, 0.0, 1.0);
        let speed = sqrt_f32(vx * vx + vz * vz);
        let yaw_rate_safe = clamp_f32(yaw_rate, -4.5, 4.5);
        let is_moving = !immobile && (speed > 0.35 || abs_f32(yaw_rate_safe) > 0.18);
        let d_legs = [clamp_f32(d_leg_l, 0.0, 1.0), clamp_f32(d_leg_r, 0.0, 1.0)];
        let speed_norm = clamp_f32(speed / 11.67, 0.0, 1.25);
        let est_swing_dur = clamp_f32(0.42 - 0.20 * speed_norm, 0.20, 0.44)
            * clamp_f32(load_ratio, 0.85, 1.35)
            * (1.0 + 0.30 * tau);

        let mut peak_swing_mps = 0.0f32;

        // Where each foot stands, or is about to land.
        let footing = [0, 1].map(|i| {
            let leg = &self.legs[i];
            if leg.mode == FootMode::Swinging {
                leg.target_pos
            } else {
                leg.world_pos
            }
        });
        let foot_gap = min_foot_gap_m(rig);

        let ideal_target = |idx: usize, swing_dur_est: f32| -> (f32, f32) {
            let side = if idx == 0 { -1.0 } else { 1.0 };
            let d_leg = d_legs[idx];
            let idle_bias = if is_moving {
                0.0
            } else if idx == 0 {
                -rig.stance_bias_fwd_m * 0.75
            } else {
                rig.stance_bias_fwd_m
            };
            let hip_x =
                chassis_x + right.x * (side * rig.track_m()) + fwd.x * (rig.hip_fwd_m + idle_bias);
            let hip_z =
                chassis_z + right.z * (side * rig.track_m()) + fwd.z * (rig.hip_fwd_m + idle_bias);

            let rel_x = hip_x - chassis_x;
            let rel_z = hip_z - chassis_z;
            let vrot_x = yaw_rate_safe * rel_z;
            let vrot_z = -yaw_rate_safe * rel_x;

            let lead_t = (0.52 * swing_dur_est + 0.05) * (1.0 - 0.45 * d_leg) * (1.0 - 0.35 * tau);
            let mut lx = (vx + vrot_x) * lead_t;
            let mut lz = (vz + vrot_z) * lead_t;
            let l_mag = sqrt_f32(lx * lx + lz * lz);
            let reach_cap = rig.max_stride_reach_m * (1.0 - 0.40 * d_leg);
            if l_mag > reach_cap && l_mag > 1e-4 {
                let s = reach_cap / l_mag;
                lx *= s;
                lz *= s;
            }
            // Going sideways the lead foot lands far enough out that the chassis is
            // still between the feet when that foot lifts again.
            let drift = (vx * right.x + vz * right.z) * 0.9 * swing_dur_est;
            lx += right.x * drift;
            lz += right.z * drift;
            // A foot stays on its own side of the other one, so a sidestep is a
            // shuffle: the lead foot reaches out, the trailing foot closes up to it.
            let other = footing[1 - idx];
            let apart = side
                * ((hip_x + lx - other.x) * right.x + (hip_z + lz - other.z) * right.z);
            let open = side * max_f32(0.0, foot_gap - apart);
            let raw_x = clamp_f32(
                hip_x + lx + right.x * open,
                terrain.x_min + 1.5,
                terrain.x_max - 1.5,
            );
            let raw_z = clamp_f32(hip_z + lz + right.z * open, terrain.z_min, terrain.z_max);
            obstacles.project_outside_solids(raw_x, raw_z, rig.foot_radius_m, rig.max_step_height_m)
        };

        // Starts a swing from where the foot stands.
        let lift_off = |leg: &mut FootState, idx: usize, (tx, tz): (f32, f32)| {
            let (d_leg, d_other) = (d_legs[idx], d_legs[1 - idx]);
            let start = leg.world_pos;
            let span = sqrt_f32((tx - start.x) * (tx - start.x) + (tz - start.z) * (tz - start.z));
            let surf_t = obstacles.sample_surface(
                terrain,
                tx,
                tz,
                rig.foot_radius_m,
                rig.max_step_height_m,
            );

            let mut peak_obs_y = max_f32(start.y, surf_t.height_m);
            for u in [0.20f32, 0.35, 0.50, 0.65, 0.80] {
                let sx = lerp_f32(start.x, tx, u);
                let sz = lerp_f32(start.z, tz, u);
                let mid_s = obstacles.sample_surface(
                    terrain,
                    sx,
                    sz,
                    rig.foot_radius_m * 0.75,
                    rig.max_step_height_m,
                );
                peak_obs_y = max_f32(peak_obs_y, mid_s.height_m);
            }
            let base_mid_y = 0.5 * (start.y + surf_t.height_m);
            let h_nom = clamp_f32(0.84 + 0.16 * span, 0.84, 1.58)
                * (1.0 - 0.40 * d_leg)
                * (1.0 - 0.30 * tau);
            let h_clear = max_f32(h_nom, (peak_obs_y - base_mid_y) + 0.44);

            let base_dur = clamp_f32(0.42 - 0.20 * speed_norm + span * 0.012, 0.19, 0.48);
            let dur = base_dur
                * clamp_f32(load_ratio, 0.85, 1.35)
                * (1.0 + 0.38 * d_leg)
                * (1.0 - 0.12 * d_other)
                * (1.0 + 0.30 * tau);

            leg.mode = FootMode::Swinging;
            leg.swing_t = 0.0;
            leg.start_pos = start;
            leg.start_yaw = leg.foot_yaw;
            leg.start_pitch = leg.foot_pitch;
            leg.target_pos = Vec3::new(tx, surf_t.height_m, tz);
            leg.target_normal = surf_t.normal;
            leg.surface_mat = surf_t.material;
            leg.target_yaw = heading_yaw;
            leg.swing_duration = clamp_f32(dur, 0.19, 0.70);
            leg.arc_clearance_m = clamp_f32(h_clear, 0.65, 2.25);
        };

        let mut stance_lag = [0.0f32; 2];
        for (i, lag) in stance_lag.iter_mut().enumerate() {
            let side = if i == 0 { -1.0 } else { 1.0 };
            let hx = chassis_x + right.x * (side * rig.track_m()) + fwd.x * rig.hip_fwd_m;
            let hz = chassis_z + right.z * (side * rig.track_m()) + fwd.z * rig.hip_fwd_m;
            let dx = self.legs[i].world_pos.x - hx;
            let dz = self.legs[i].world_pos.z - hz;
            *lag = sqrt_f32(dx * dx + dz * dz);
        }

        for i in 0..2 {
            let other_lag = stance_lag[1 - i];
            let leg = &mut self.legs[i];
            let side = if i == 0 { -1.0 } else { 1.0 };
            let hip_x = chassis_x + right.x * (side * rig.track_m()) + fwd.x * rig.hip_fwd_m;
            let hip_z = chassis_z + right.z * (side * rig.track_m()) + fwd.z * rig.hip_fwd_m;
            let hip_pin = Vec3::new(
                hip_x - right.x * (side * rig.foot_out_m),
                waist_world_y + rig.hip_up_m,
                hip_z - right.z * (side * rig.foot_out_m),
            );

            if immobile {
                step_dragged_leg(leg, hip_x, hip_z, heading_yaw, rig, terrain, obstacles);
                continue;
            }
            if leg.mode == FootMode::Disabled {
                leg.mode = FootMode::Planted;
            }
            if leg.mode == FootMode::Airborne {
                let hip_world = Vec3::new(hip_x, waist_world_y + rig.hip_up_m, hip_z);
                step_airborne_leg(
                    leg,
                    hip_world,
                    fwd,
                    heading_yaw,
                    l_nom + rig.sole_offset_m,
                    vy,
                    rig,
                    dt,
                    terrain,
                    obstacles,
                );
                let foot = leg.world_pos;
                let ground = obstacles.sample_surface(
                    terrain,
                    foot.x,
                    foot.z,
                    rig.foot_radius_m,
                    rig.max_step_height_m,
                );
                leg.keep_travel(hip_pin, min_f32(ground.height_m, foot.y), fwd, rig);
                continue;
            }

            if leg.mode == FootMode::Swinging {
                let urgency = 1.0 + clamp_f32((other_lag - 1.95) * 0.75, 0.0, 1.10);
                leg.swing_t += (dt * urgency) / max_f32(0.16, leg.swing_duration);

                if leg.swing_t < 0.72 && !immobile {
                    let (tx, tz) = ideal_target(i, leg.swing_duration);
                    let follow = 1.0 - exp_f32(-9.0 * dt);
                    leg.target_pos.x = lerp_f32(leg.target_pos.x, tx, follow);
                    leg.target_pos.z = lerp_f32(leg.target_pos.z, tz, follow);
                    let surf = obstacles.sample_surface(
                        terrain,
                        leg.target_pos.x,
                        leg.target_pos.z,
                        rig.foot_radius_m,
                        rig.max_step_height_m,
                    );
                    leg.target_pos.y = surf.height_m;
                    leg.target_normal = surf.normal;
                    leg.surface_mat = surf.material;
                    leg.target_yaw = heading_yaw;
                }

                if leg.swing_t >= 1.0 {
                    leg.mode = FootMode::Planted;
                    leg.swing_t = 0.0;
                    leg.planted_time = 0.0;
                    leg.world_pos = leg.target_pos;
                    leg.foot_vel = Vec3::ZERO;
                    leg.world_normal = leg.target_normal;
                    leg.foot_yaw = leg.target_yaw;
                    leg.heel_lift_m = 0.0;

                    let (f_foot, _) = sim_heading_basis(leg.foot_yaw);
                    let stride_dx = leg.target_pos.x - leg.start_pos.x;
                    let stride_dz = leg.target_pos.z - leg.start_pos.z;
                    let stride_span = sqrt_f32(stride_dx * stride_dx + stride_dz * stride_dz);
                    let move_sign = if stride_dx * f_foot.x + stride_dz * f_foot.z >= -0.05 {
                        1.0
                    } else {
                        -1.0
                    };

                    let slope_pitch = clamp_f32(
                        -atan2_f32(
                            leg.world_normal.x * f_foot.x + leg.world_normal.z * f_foot.z,
                            max_f32(0.15, leg.world_normal.y),
                        ) * 0.85,
                        -0.42,
                        0.42,
                    );

                    leg.foot_pitch = slope_pitch - 0.11 * move_sign;
                    leg.foot_pitch_vel = 1.75 * move_sign;

                    let mass_factor = clamp_f32(w_eff / 40.0, 0.85, 1.55);
                    let intensity = clamp_f32(0.46 + speed / 14.0 + stride_span / 6.5, 0.42, 1.28)
                        * mass_factor
                        * (1.0 + 0.25 * tau);

                    out.planted = Some(FootPlantEvent {
                        leg_idx: i as u8,
                        intensity,
                        pos_sim: leg.world_pos,
                        normal_sim: leg.world_normal,
                        surface_mat: leg.surface_mat,
                        move_sign,
                    });
                } else {
                    let t = clamp_f32(leg.swing_t, 0.0, 1.0);
                    let h_t = smootherstep_f32(t);
                    let base_y = lerp_f32(leg.start_pos.y, leg.target_pos.y, h_t);
                    let lift_curve = pow_f32(max_f32(0.0, sin_f32(PI * t)), 0.82);

                    leg.world_pos.x = lerp_f32(leg.start_pos.x, leg.target_pos.x, h_t);
                    leg.world_pos.z = lerp_f32(leg.start_pos.z, leg.target_pos.z, h_t);
                    leg.world_pos.y = base_y + lift_curve * leg.arc_clearance_m;
                    leg.pass_around(footing[1 - i], h_t, rig.travel.pass_m);
                    leg.foot_yaw = lerp_angle_f32(leg.start_yaw, leg.target_yaw, h_t);
                    leg.heel_lift_m = 0.0;

                    let (f_foot, _) = sim_heading_basis(leg.foot_yaw);
                    let stride_dx = leg.target_pos.x - leg.start_pos.x;
                    let stride_dz = leg.target_pos.z - leg.start_pos.z;
                    let stride_span = sqrt_f32(stride_dx * stride_dx + stride_dz * stride_dz);
                    let move_sign = if stride_dx * f_foot.x + stride_dz * f_foot.z >= -0.05 {
                        1.0
                    } else {
                        -1.0
                    };

                    let target_slope = clamp_f32(
                        -atan2_f32(
                            leg.target_normal.x * f_foot.x + leg.target_normal.z * f_foot.z,
                            max_f32(0.15, leg.target_normal.y),
                        ) * 0.85,
                        -0.42,
                        0.42,
                    );
                    let target_pitch = lerp_f32(
                        leg.start_pitch,
                        target_slope - 0.10 * move_sign,
                        smoothstep_f32(t),
                    ) + sin_f32(PI * t) * 0.20 * move_sign;
                    let a_acc = 220.0 * (target_pitch - leg.foot_pitch) - 20.0 * leg.foot_pitch_vel;
                    leg.foot_pitch_vel += a_acc * dt;
                    leg.foot_pitch =
                        clamp_f32(leg.foot_pitch + leg.foot_pitch_vel * dt, -0.58, 0.58);
                    leg.keep_travel(hip_pin, base_y, fwd, rig);

                    let hang = sin_f32(PI * clamp_f32(t * 1.05, 0.0, 1.0));
                    let front_tgt = leg.foot_pitch * 0.35 + 0.42 * hang;
                    let back_tgt = leg.foot_pitch * 0.35 - 0.44 * hang;
                    let tf_acc = 165.0 * (front_tgt - leg.toe_front_ang) - 16.0 * leg.toe_front_vel;
                    let tb_acc = 165.0 * (back_tgt - leg.toe_back_ang) - 16.0 * leg.toe_back_vel;
                    leg.toe_front_vel += tf_acc * dt;
                    leg.toe_back_vel += tb_acc * dt;
                    leg.toe_front_ang =
                        clamp_f32(leg.toe_front_ang + leg.toe_front_vel * dt, -0.65, 0.65);
                    leg.toe_back_ang =
                        clamp_f32(leg.toe_back_ang + leg.toe_back_vel * dt, -0.65, 0.65);

                    peak_swing_mps = max_f32(
                        peak_swing_mps,
                        stride_span / max_f32(0.18, leg.swing_duration),
                    );
                }
            } else {
                leg.planted_time += dt;
                let (f_foot, r_foot) = sim_heading_basis(leg.foot_yaw);
                let side = if i == 0 { -1.0 } else { 1.0 };
                let hip_x = chassis_x + right.x * (side * rig.track_m()) + fwd.x * rig.hip_fwd_m;
                let hip_z = chassis_z + right.z * (side * rig.track_m()) + fwd.z * rig.hip_fwd_m;

                let v_hat_x = if speed > 0.25 { vx / speed } else { f_foot.x };
                let v_hat_z = if speed > 0.25 { vz / speed } else { f_foot.z };
                let d_behind =
                    (hip_x - leg.world_pos.x) * v_hat_x + (hip_z - leg.world_pos.z) * v_hat_z;
                let move_sign = if v_hat_x * f_foot.x + v_hat_z * f_foot.z >= 0.0 {
                    1.0
                } else {
                    -1.0
                };
                let mut toe_off_pitch = 0.0f32;
                let mut target_heel_lift = 0.0f32;
                let mut toe_off_blend = 0.0f32;
                if is_moving && d_behind > 0.72 {
                    let roll_frac = clamp_f32((d_behind - 0.72) / 1.25, 0.0, 1.0);
                    toe_off_pitch = roll_frac * 0.18 * move_sign;
                    target_heel_lift = abs_f32(sin_f32(toe_off_pitch)) * 0.62 * (1.0 + 0.50 * tau);
                    toe_off_blend = roll_frac;
                }
                leg.heel_lift_m =
                    lerp_f32(leg.heel_lift_m, target_heel_lift, 1.0 - exp_f32(-16.0 * dt));

                let slope_pitch = clamp_f32(
                    -atan2_f32(
                        leg.world_normal.x * f_foot.x + leg.world_normal.z * f_foot.z,
                        max_f32(0.15, leg.world_normal.y),
                    ) * 0.85,
                    -0.42,
                    0.42,
                );
                let slope_roll = clamp_f32(
                    atan2_f32(
                        leg.world_normal.x * r_foot.x + leg.world_normal.z * r_foot.z,
                        max_f32(0.15, leg.world_normal.y),
                    ) * 0.85,
                    -0.38,
                    0.38,
                );
                leg.foot_roll = lerp_f32(leg.foot_roll, slope_roll, 1.0 - exp_f32(-14.0 * dt));

                let target_pitch = slope_pitch + toe_off_pitch;
                let a_acc = 260.0 * (target_pitch - leg.foot_pitch) - 22.0 * leg.foot_pitch_vel;
                leg.foot_pitch_vel += a_acc * dt;
                leg.foot_pitch = clamp_f32(leg.foot_pitch + leg.foot_pitch_vel * dt, -0.58, 0.58);

                let fx_tip = leg.world_pos.x + f_foot.x * rig.toe_front_len_m;
                let fz_tip = leg.world_pos.z + f_foot.z * rig.toe_front_len_m;
                let bx_tip = leg.world_pos.x - f_foot.x * rig.toe_back_len_m;
                let bz_tip = leg.world_pos.z - f_foot.z * rig.toe_back_len_m;
                let fh = obstacles
                    .sample_surface(terrain, fx_tip, fz_tip, 0.25, rig.max_step_height_m)
                    .height_m;
                let bh = obstacles
                    .sample_surface(terrain, bx_tip, bz_tip, 0.25, rig.max_step_height_m)
                    .height_m;

                let front_secant = atan2_f32(leg.world_pos.y - fh, rig.toe_front_len_m);
                let back_secant = -atan2_f32(leg.world_pos.y - bh, rig.toe_back_len_m);
                let conform_f = clamp_f32(0.60 * front_secant + 0.40 * slope_pitch, -0.45, 0.45);
                let conform_b = clamp_f32(0.60 * back_secant + 0.40 * slope_pitch, -0.45, 0.45)
                    - toe_off_blend * 0.24 * move_sign;

                let tf_acc = 290.0 * (conform_f - leg.toe_front_ang) - 24.0 * leg.toe_front_vel;
                let tb_acc = 290.0 * (conform_b - leg.toe_back_ang) - 24.0 * leg.toe_back_vel;
                leg.toe_front_vel += tf_acc * dt;
                leg.toe_back_vel += tb_acc * dt;
                leg.toe_front_ang =
                    clamp_f32(leg.toe_front_ang + leg.toe_front_vel * dt, -0.58, 0.58);
                leg.toe_back_ang = clamp_f32(leg.toe_back_ang + leg.toe_back_vel * dt, -0.58, 0.58);

                // Out of length. It leaves the ground now, even with the other foot in the air, or
                // the body would drag it along.
                let longest_m = rig.travel.longest_m;
                if longest_m > 0.0 && leg.ankle(fwd, rig).dist(hip_pin) > longest_m {
                    lift_off(leg, i, ideal_target(i, est_swing_dur));
                    self.step_parity = (1 - i) as u8;
                    out.lifted_leg = Some(i as u8);
                }
            }
        }

        self.active_swing_speed = lerp_f32(
            self.active_swing_speed,
            peak_swing_mps,
            1.0 - exp_f32(-12.0 * dt),
        );
        self.leg_servo_speed_rad_s = clamp_f32(
            self.active_swing_speed * 0.55 + abs_f32(yaw_rate) * 0.65,
            0.0,
            8.0,
        );

        let both_planted = self
            .legs
            .iter()
            .all(|leg| matches!(leg.mode, FootMode::Planted | FootMode::PreSwingTransfer));

        if both_planted && !immobile {
            if self.transfer.active {
                self.transfer.t += dt;
                if self.transfer.t >= self.transfer.duration {
                    self.transfer.active = false;
                    let idx = (self.transfer.swing_leg_idx as usize).min(1);
                    let other = 1 - idx;

                    let (tx, tz) = ideal_target(idx, est_swing_dur);
                    self.legs[idx].mode = FootMode::Planted;
                    let start = self.legs[idx].world_pos;
                    let span =
                        sqrt_f32((tx - start.x) * (tx - start.x) + (tz - start.z) * (tz - start.z));
                    let yaw_err = abs_f32(wrap_angle_f32(heading_yaw - self.legs[idx].foot_yaw));

                    if span > 0.22 || yaw_err > 0.24 {
                        lift_off(&mut self.legs[idx], idx, (tx, tz));
                        self.step_parity = other as u8;
                        out.lifted_leg = Some(idx as u8);
                    }
                }
            } else {
                let (tx0, tz0) = ideal_target(0, est_swing_dur);
                let (tx1, tz1) = ideal_target(1, est_swing_dur);
                let err0 = sqrt_f32(
                    (tx0 - self.legs[0].world_pos.x) * (tx0 - self.legs[0].world_pos.x)
                        + (tz0 - self.legs[0].world_pos.z) * (tz0 - self.legs[0].world_pos.z),
                );
                let err1 = sqrt_f32(
                    (tx1 - self.legs[1].world_pos.x) * (tx1 - self.legs[1].world_pos.x)
                        + (tz1 - self.legs[1].world_pos.z) * (tz1 - self.legs[1].world_pos.z),
                );
                let yerr0 = abs_f32(wrap_angle_f32(heading_yaw - self.legs[0].foot_yaw));
                let yerr1 = abs_f32(wrap_angle_f32(heading_yaw - self.legs[1].foot_yaw));

                let base_thresh = if is_moving {
                    clamp_f32(0.95 + 0.04 * speed, 0.95, 1.40)
                } else {
                    0.75
                };
                let min_planted_t = if speed > 6.0 { 0.020 } else { 0.050 };
                let pref = (self.step_parity as usize).min(1);
                let other = 1 - pref;
                let pref_err = if pref == 0 { err0 } else { err1 };
                let other_err = if other == 0 { err0 } else { err1 };
                let pref_yerr = if pref == 0 { yerr0 } else { yerr1 };
                let other_yerr = if other == 0 { yerr0 } else { yerr1 };

                let thresh_pref = base_thresh * (1.0 - 0.30 * d_legs[other]);
                let thresh_other = base_thresh * 1.10 * (1.0 - 0.30 * d_legs[pref]);

                let mut chosen: Option<usize> = None;
                if other_err > pref_err + 0.45
                    && self.legs[other].planted_time > min_planted_t
                    && other_err > thresh_other * 0.85
                {
                    chosen = Some(other);
                } else if self.legs[pref].planted_time > min_planted_t
                    && (pref_err > thresh_pref || pref_yerr > 0.38)
                {
                    chosen = Some(pref);
                } else if self.legs[other].planted_time > min_planted_t
                    && (other_err > thresh_other || other_yerr > 0.42)
                {
                    chosen = Some(other);
                }

                if let Some(c) = chosen {
                    self.legs[c].mode = FootMode::PreSwingTransfer;
                    self.transfer.active = true;
                    self.transfer.swing_leg_idx = c as u8;
                    self.transfer.t = 0.0;
                    self.transfer.duration =
                        clamp_f32(0.085 - 0.055 * speed_norm, 0.024, 0.095) * (1.0 + 0.60 * tau);
                }
            }
        } else {
            self.transfer.active = false;
            for leg in &mut self.legs {
                if leg.mode == FootMode::PreSwingTransfer {
                    leg.mode = FootMode::Planted;
                }
            }
        }

        out
    }
}
#[derive(Copy, Clone, Debug)]
pub struct MultiLegGaitState<const N: usize> {
    pub feet: [Vec3; N],
    pub start: [Vec3; N],
    pub target: [Vec3; N],
    pub swing_t: [f32; N],
    pub swinging: [bool; N],
    pub pair_parity: u8,
    pub initialized: bool,
    pub modes: [FootMode; N],
    transfer_time: f32,
}

impl<const N: usize> Default for MultiLegGaitState<N> {
    fn default() -> Self {
        Self {
            feet: [Vec3::ZERO; N],
            start: [Vec3::ZERO; N],
            target: [Vec3::ZERO; N],
            swing_t: [0.; N],
            swinging: [false; N],
            pair_parity: 0,
            initialized: false,
            modes: [FootMode::Planted; N],
            transfer_time: 0.0,
        }
    }
}

#[derive(Copy, Clone, Debug, Default)]
pub struct SolvedLeg3D {
    pub hip_gl: Vec3,
    pub knee_gl: Vec3,
    pub ankle_gl: Vec3,
    pub foot_gl: Vec3,
    pub thigh_mat: Mat3x4,
    pub shin_mat: Mat3x4,
    pub ankle_mat: Mat3x4,
    pub toe_front_mat: Mat3x4,
    pub toe_back_mat: Mat3x4,
    pub knee_piston_a: Vec3,
    pub knee_piston_b: Vec3,
    pub ankle_piston_a: Vec3,
    pub ankle_piston_b: Vec3,
}

impl SolvedLeg3D {
    pub fn knee_piston(self, radius: f32) -> PistonSocket {
        PistonSocket::between(self.knee_piston_a, self.knee_piston_b, radius)
    }

    pub fn ankle_piston(self, radius: f32) -> PistonSocket {
        PistonSocket::between(self.ankle_piston_a, self.ankle_piston_b, radius)
    }

    /// A strut straight from hip to ankle, in the plane the two links fold in.
    pub fn strut(self) -> NestedStrut {
        let hinge = self.thigh_mat.transform_dir(Vec3::new(0.0, 0.0, 1.0));
        NestedStrut::between(self.hip_gl, self.ankle_gl, hinge)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn solve_analytical_leg_3d(
    hip_gl: Vec3,
    foot_gl: Vec3,
    foot_normal_gl: Vec3,
    pelvis_fwd_gl: Vec3,
    pelvis_right_gl: Vec3,
    foot_yaw: f32,
    foot_pitch: f32,
    heel_lift_m: f32,
    toe_front_ang: f32,
    toe_back_ang: f32,
    radial_hint_gl: Vec3,
    rig: &LegRigSpec,
) -> SolvedLeg3D {
    let FootAxes {
        right: r_foot,
        flat_fwd: f_slope,
        flat_up: u_foot,
        fwd: f_tilted,
        up: u_tilted,
    } = FootAxes::new(foot_normal_gl, pelvis_fwd_gl, foot_yaw, foot_pitch);

    let sole_to_ankle = u_tilted.scale(rig.sole_offset_m) + Vec3::new(0.0, heel_lift_m, 0.0);
    let (mut foot_gl, mut ankle_raw) = (foot_gl, foot_gl + sole_to_ankle);
    let span_m = ankle_raw.dist(hip_gl);
    let mut can_m = max_f32(span_m, rig.travel.shortest_m);
    if rig.travel.longest_m > 0.0 {
        can_m = min_f32(can_m, rig.travel.longest_m);
    }
    if can_m != span_m {
        // Out of this leg's travel. The whole foot moves, so it stays on its ankle.
        let mut away = (ankle_raw - hip_gl).normalize_or_zero();
        if away == Vec3::ZERO {
            away = Vec3::new(0.0, -1.0, 0.0);
        }
        ankle_raw = hip_gl + away.scale(can_m);
        foot_gl = ankle_raw - sole_to_ankle;
    }
    let mut f_leg = (pelvis_fwd_gl + f_slope).normalize_or_zero();
    if f_leg.len_sq() < 0.01 || rig.pole_mode == 2 {
        f_leg = pelvis_fwd_gl;
    }
    let up_knee = rig.pole_mode == 1;
    let pole = if up_knee {
        Vec3::new(0.0, 1.0, 0.0) + radial_hint_gl.scale(0.35)
    } else {
        -f_leg
    };
    let (l1, l2) = (rig.l1_thigh_m, rig.l2_shin_m);
    let chain = solve_two_link(hip_gl, ankle_raw, pole, pelvis_right_gl, l1, l2);
    let (knee_gl, ankle_gl) = (chain.knee, chain.end);
    let mut n_hinge = chain.bend.cross(chain.direction).normalize_or_zero();
    if up_knee || n_hinge.dot(pelvis_right_gl) < 0.0 {
        n_hinge = -n_hinge;
    }

    let y1 = (hip_gl - knee_gl).normalize_or_zero();
    let x1 = y1.cross(n_hinge).normalize_or_zero();
    let z1 = x1.cross(y1).normalize_or_zero();
    let thigh_mid = hip_gl.lerp(knee_gl, 0.5);
    let thigh_mat = Mat3x4::from_basis_pos_scale(x1, y1, z1, thigh_mid, Vec3::new(1.0, l1, 1.0));

    let y2 = (knee_gl - ankle_gl).normalize_or_zero();
    let x2 = y2.cross(n_hinge).normalize_or_zero();
    let z2 = x2.cross(y2).normalize_or_zero();
    let shin_mid = knee_gl.lerp(ankle_gl, 0.5);
    let shin_mat = Mat3x4::from_basis_pos_scale(x2, y2, z2, shin_mid, Vec3::new(1.0, l2, 1.0));

    let ankle_mat = Mat3x4::from_basis_pos_scale(
        f_tilted,
        u_tilted,
        r_foot,
        ankle_gl - u_tilted.scale(rig.sole_offset_m * 0.50),
        Vec3::new(1.0, 1.0, 1.0),
    );

    let q_tf = Quat::from_axis_angle(r_foot, -toe_front_ang);
    let tf_f = q_tf.rotate_vec3(f_slope).normalize_or_zero();
    let tf_u = q_tf.rotate_vec3(u_foot).normalize_or_zero();
    let toe_front_hinge = foot_gl + u_tilted.scale(0.24) + f_tilted.scale(0.38);
    let toe_front_mat = Mat3x4::from_basis_pos_scale(
        tf_f,
        tf_u,
        r_foot,
        toe_front_hinge + tf_f.scale(rig.toe_front_len_m * 0.45),
        Vec3::new(1.0, 1.0, 1.0),
    );

    let q_tb = Quat::from_axis_angle(r_foot, -toe_back_ang);
    let tb_f = q_tb.rotate_vec3(f_slope).normalize_or_zero();
    let tb_u = q_tb.rotate_vec3(u_foot).normalize_or_zero();
    let toe_back_hinge = foot_gl + u_tilted.scale(0.24) - f_tilted.scale(0.36);
    let toe_back_mat = Mat3x4::from_basis_pos_scale(
        tb_f,
        tb_u,
        r_foot,
        toe_back_hinge - tb_f.scale(rig.toe_back_len_m * 0.45),
        Vec3::new(1.0, 1.0, 1.0),
    );

    let knee_piston_a = hip_gl.lerp(knee_gl, 0.46) + x1.scale(0.36);
    let knee_piston_b = knee_gl.lerp(ankle_gl, 0.34) + x2.scale(0.34);
    let ankle_piston_a = knee_gl.lerp(ankle_gl, 0.65) - x2.scale(0.28);
    let ankle_piston_b = ankle_gl - f_tilted.scale(0.36) - u_tilted.scale(0.45);

    SolvedLeg3D {
        hip_gl,
        knee_gl,
        ankle_gl,
        foot_gl,
        thigh_mat,
        shin_mat,
        ankle_mat,
        toe_front_mat,
        toe_back_mat,
        knee_piston_a,
        knee_piston_b,
        ankle_piston_a,
        ankle_piston_b,
    }
}

pub fn step_dragged_leg(
    leg: &mut FootState,
    hip_x: f32,
    hip_z: f32,
    heading_yaw: f32,
    rig: &LegRigSpec,
    terrain: &TerrainField,
    obstacles: &ObstacleRegistry,
) {
    leg.mode = FootMode::Disabled;
    let dx = leg.world_pos.x - hip_x;
    let dz = leg.world_pos.z - hip_z;
    let d2 = dx * dx + dz * dz;
    let max_off = 2.2f32;
    let (fx, fz) = if d2 > max_off * max_off {
        let d = sqrt_f32(d2);
        (hip_x + dx * (max_off / d), hip_z + dz * (max_off / d))
    } else {
        (leg.world_pos.x, leg.world_pos.z)
    };
    let surf = obstacles.sample_surface(terrain, fx, fz, rig.foot_radius_m, rig.max_step_height_m);
    leg.world_pos = Vec3::new(fx, surf.height_m, fz);
    leg.world_normal = surf.normal;
    leg.surface_mat = surf.material;
    leg.foot_yaw = heading_yaw;
    leg.heel_lift_m = 0.0;
    leg.swing_t = 0.0;
    leg.foot_pitch = 0.20;
    leg.foot_pitch_vel = 0.0;
    leg.toe_front_ang = 0.35;
    leg.toe_back_ang = -0.35;
}
#[allow(clippy::too_many_arguments)]
pub fn step_airborne_leg(
    leg: &mut FootState,
    hip_world: Vec3,
    fwd: Vec3,
    heading_yaw: f32,
    l_nom: f32,
    vy: f32,
    rig: &LegRigSpec,
    dt: f32,
    terrain: &TerrainField,
    obstacles: &ObstacleRegistry,
) {
    let (reach, sweep, ankle_pitch) = if vy > 1.2 {
        (0.62, -0.15, -0.42)
    } else if vy < -1.0 {
        (0.96, 0.52, 0.28)
    } else {
        (0.85, 0.40, 0.18)
    };
    let target_x = hip_world.x + fwd.x * sweep;
    let target_z = hip_world.z + fwd.z * sweep;
    let surf = obstacles.sample_surface(
        terrain,
        target_x,
        target_z,
        rig.foot_radius_m,
        rig.max_step_height_m,
    );
    let target_y = max_f32(surf.height_m, hip_world.y - reach * l_nom);
    let target = Vec3::new(target_x, target_y, target_z);

    let acc = (target - leg.world_pos).scale(280.0) - leg.foot_vel.scale(30.0);
    leg.foot_vel = leg.foot_vel + acc.scale(dt);
    leg.world_pos = leg.world_pos + leg.foot_vel.scale(dt);

    let support = obstacles.sample_surface(
        terrain,
        leg.world_pos.x,
        leg.world_pos.z,
        rig.foot_radius_m,
        rig.max_step_height_m,
    );
    if leg.world_pos.y < support.height_m {
        leg.world_pos.y = support.height_m;
        leg.foot_vel.y = leg.foot_vel.y.max(0.0);
    }

    // Reach is the hard constraint even if the terrain is above the reachable cap.
    let max_reach = (rig.l1_thigh_m + rig.l2_shin_m).max(0.0) * 0.94;
    let from_hip = leg.world_pos - hip_world;
    let dist_hip = from_hip.len();
    if dist_hip > max_reach {
        let direction = from_hip.scale(dist_hip.recip());
        leg.world_pos = hip_world + direction.scale(max_reach);
        let radial_v = leg.foot_vel.dot(direction).max(0.0);
        leg.foot_vel = leg.foot_vel - direction.scale(radial_v);
    }
    let surf = obstacles.sample_surface(
        terrain,
        leg.world_pos.x,
        leg.world_pos.z,
        rig.foot_radius_m,
        rig.max_step_height_m,
    );
    leg.mode = FootMode::Airborne;
    leg.world_normal = surf.normal;
    leg.surface_mat = surf.material;
    leg.foot_yaw = heading_yaw;
    leg.heel_lift_m = 0.0;

    let a_acc = 180.0 * (ankle_pitch - leg.foot_pitch) - 18.0 * leg.foot_pitch_vel;
    leg.foot_pitch_vel += a_acc * dt;
    leg.foot_pitch = clamp_f32(leg.foot_pitch + leg.foot_pitch_vel * dt, -0.58, 0.58);

    let tf_acc = 165.0 * (0.42 - leg.toe_front_ang) - 16.0 * leg.toe_front_vel;
    let tb_acc = 165.0 * (-0.44 - leg.toe_back_ang) - 16.0 * leg.toe_back_vel;
    leg.toe_front_vel += tf_acc * dt;
    leg.toe_back_vel += tb_acc * dt;
    leg.toe_front_ang = clamp_f32(leg.toe_front_ang + leg.toe_front_vel * dt, -0.65, 0.65);
    leg.toe_back_ang = clamp_f32(leg.toe_back_ang + leg.toe_back_vel * dt, -0.65, 0.65);
}

mod multi_leg;
mod hip;
pub use hip::*;
mod run;
pub use run::*;
pub use multi_leg::FootLayout;

mod suspension;
pub use suspension::*;
mod geometry;
pub use geometry::*;
