//! A two-legged gait with a real run in it. Below walking speed one foot is always down. Above it
//! both feet leave the ground between steps, as they must once the body moves too fast to vault
//! over a planted leg. A clock paces the steps, and each foot lands ahead of the hip by half the
//! ground the body will cover on it, further ahead to brake and further back to speed up.

use super::*;

/// How a body runs. Distances are metres.
#[derive(Copy, Clone, Debug)]
pub struct RunSpec {
    /// Most ground a foot covers while it carries.
    pub stance_m: f32,
    /// From the middle of the body out to the line a foot runs on. Walking uses the rig's own.
    pub run_track_m: f32,
    /// How high a foot swings, walking and running.
    pub lift_m: [f32; 2],
    /// Speeds in m/s at which the walk starts to turn into a run, and at which it has.
    pub run_mps: [f32; 2],
    /// Seconds from one footfall to the next, walking, running and flat out.
    pub step_s: [f32; 3],
    /// Seconds each foot stays down, as a share of a step: walking and running.
    pub stance: [f32; 2],
    /// How far a foot lands to the side of its hip, as a share of the hip's height.
    pub aside: f32,
    /// Least a foot is out from the middle of the body on its own side when it lifts.
    pub keep_m: f32,
    /// How far ahead of its hip a foot swings, as a share of how far below it is. Keeps a raised
    /// thigh clear of the body.
    pub reach: f32,
    /// How far the feet shift against an acceleration, in metres for each m/s2.
    pub lean_s2: f32,
    /// The speed that counts as flat out.
    pub top_mps: f32,
}

/// What the body is doing this tick, in simulation space.
#[derive(Copy, Clone, Debug)]
pub struct RunDrive {
    pub at: Vec3,
    /// Velocity and acceleration. `y` is up.
    pub vel: Vec3,
    pub acc: Vec3,
    pub yaw: f32,
    pub yaw_rate: f32,
    /// The legs are still stopping a fall, so the foot that carries stays down.
    pub braced: bool,
    pub dt: f32,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct RunState {
    /// Steps along the stride, 0 to 1, for the left foot. The right one is half a stride behind.
    pub phase: f32,
    pub stepping: bool,
    /// Was in the air last tick.
    pub flying: bool,
    /// What each foot pushes up with, as a share of the body's weight.
    pub push: [f32; 2],
}

/// The mean of `sin(PI * t^0.75)` for t from 0 to 1.
const PULSE_MEAN: f32 = 0.6560;

fn wrap01(v: f32) -> f32 {
    let v = v - (v as i32) as f32;
    if v < 0.0 {
        v + 1.0
    } else {
        v
    }
}

impl RunSpec {
    /// How much of a run this speed is, 0 to 1.
    pub fn run_share(&self, speed: f32) -> f32 {
        smoothstep_f32(clamp_f32(
            (speed - self.run_mps[0]) / (self.run_mps[1] - self.run_mps[0]),
            0.0,
            1.0,
        ))
    }

    /// Seconds between footfalls, and seconds each foot stays down.
    pub fn timing(&self, speed: f32, sideways: f32) -> (f32, f32) {
        let run = self.run_share(speed);
        let fast = clamp_f32(
            (speed - self.run_mps[1]) / max_f32(0.1, self.top_mps - self.run_mps[1]),
            0.0,
            1.0,
        );
        let [walk_s, run_s, top_s] = self.step_s;
        let step = lerp_f32(lerp_f32(walk_s, run_s, run), top_s, fast) * (1.0 - 0.30 * sideways);
        let stance = step * lerp_f32(self.stance[0], self.stance[1], run);
        (step, min_f32(stance, self.stance_m / max_f32(0.1, speed)))
    }
}

impl RunState {
    fn foot_phase(&self, i: usize) -> f32 {
        wrap01(self.phase + 0.5 * i as f32)
    }

    fn set_foot_phase(&mut self, i: usize, at: f32) {
        self.phase = wrap01(at - 0.5 * i as f32);
    }

    /// Any foot that carries.
    pub fn grounded(&self) -> bool {
        self.push[0] + self.push[1] > 0.0
    }

    pub fn step(
        &mut self,
        spec: &RunSpec,
        gait: &mut BipedalGaitState,
        drive: &RunDrive,
        rig: &LegRigSpec,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
    ) -> GaitTickOutput {
        let mut out = GaitTickOutput::default();
        let RunDrive { at, vel, acc, yaw, yaw_rate, braced, dt } = *drive;
        let (fwd, right) = sim_heading_basis(yaw);
        let flat = |v: Vec3| Vec3::new(v.x, 0.0, v.z);
        let (vel_flat, acc_flat) = (flat(vel), flat(acc));
        let speed = vel_flat.len();
        let sideways = abs_f32(vel_flat.dot(right)) / max_f32(speed, 1.0);
        let run = spec.run_share(speed);
        let track = lerp_f32(rig.track_m(), spec.run_track_m, run * (1.0 - sideways));
        let hip = |i: usize| {
            let side = if i == 0 { -1.0 } else { 1.0 };
            at + right.scale(side * rig.hip_lat_m)
                + fwd.scale(rig.hip_fwd_m)
                + Vec3::new(0.0, rig.hip_up_m, 0.0)
        };
        let ground = |x: f32, z: f32| {
            obstacles.sample_surface(terrain, x, z, rig.foot_radius_m, rig.max_step_height_m)
        };

        if gait.legs.iter().any(|leg| leg.mode == FootMode::Airborne) {
            self.flying = true;
            self.stepping = false;
            self.push = [0.0; 2];
            for i in 0..2 {
                fly(&mut gait.legs[i], i, hip(i), vel, fwd, yaw, dt, spec.reach, rig, &ground);
            }
            return out;
        }

        let moving = speed > 0.35 || abs_f32(yaw_rate) > 0.18;
        let under = ground(at.x, at.z).height_m;
        let hip_m = max_f32(1.0, at.y + rig.hip_up_m - under - rig.sole_offset_m);
        let (step_s, stance_s) = spec.timing(speed, sideways);
        // A hip opens less far to the side than it swings ahead.
        let aside_m = spec.aside * hip_m;
        let stance_s = min_f32(stance_s, 2.0 * aside_m / max_f32(0.1, abs_f32(vel_flat.dot(right))));
        let duty = clamp_f32(stance_s / (2.0 * step_s), 0.08, 0.70);
        let track_gap = min_f32(min_foot_gap_m(rig), 1.6 * track);

        // Lands turned halfway to where the body will point when the foot leaves again.
        let foot_yaw = |ahead: f32| {
            wrap_angle_f32(yaw + clamp_f32(yaw_rate * (ahead + 0.5 * stance_s), -0.6, 0.6))
        };
        // Where foot `i` should come down, `ahead` seconds from now.
        let place = |i: usize, ahead: f32, other: Vec3| {
            let side = if i == 0 { -1.0 } else { 1.0 };
            let idle = if moving {
                0.0
            } else if i == 0 {
                -rig.stance_bias_fwd_m * 0.75
            } else {
                rig.stance_bias_fwd_m
            };
            let out_m = right.scale(side * track) + fwd.scale(rig.hip_fwd_m + idle);
            let turn = Vec3::new(yaw_rate * out_m.z, 0.0, -yaw_rate * out_m.x);
            // To push the body along, a foot stands behind it. To hold it back, ahead of it.
            let mut lean = acc_flat.scale(-spec.lean_s2);
            let most = 1.2;
            if lean.len() > most {
                lean = lean.normalize_or_zero().scale(most);
            }
            let mut reach = vel_flat.scale(0.5 * stance_s) + if moving { lean } else { Vec3::ZERO };
            // The lower the body, the less a leg can stretch out along the ground and still carry.
            let far = 0.62 * hip_m;
            if reach.len() > far {
                reach = reach.normalize_or_zero().scale(far);
            }
            let over = reach.dot(right);
            reach = reach + right.scale(clamp_f32(over, -aside_m, aside_m) - over);
            let mut p = at
                + out_m
                + vel_flat.scale(ahead)
                + turn.scale(min_f32(ahead + 0.5 * stance_s, 0.5))
                + reach;
            // A foot stays on its own side of the other one. In flight the body has moved on, so
            // the other foot counts from where the body will leave it.
            let apart = side * (p - other).dot(right);
            p = p + right.scale(side * max_f32(0.0, track_gap - apart) * (1.0 - run * (1.0 - sideways)));
            // The body drifts and turns over a foot that carries it. The foot must be on its own
            // side when it lands and still be there when it lifts, or the other leg swings into it.
            let own = |p: Vec3, then: f32| {
                let (_, right) = sim_heading_basis(yaw + clamp_f32(yaw_rate * then, -0.9, 0.9));
                let body = at + vel_flat.scale(then) + acc_flat.scale(0.5 * then * then);
                (side * (p - body).dot(right), right.scale(side))
            };
            let (at_lift, out) = own(p, ahead + stance_s);
            p = p + out.scale(clamp_f32(spec.keep_m - at_lift, 0.0, aside_m));
            // No further out than the hip opens.
            let (landing, out) = own(p, ahead);
            p = p + out.scale(clamp_f32(landing, spec.keep_m, rig.hip_lat_m + aside_m) - landing);
            // Shorter steps on to rising ground, or the thigh would come up into the body.
            let pin = hip(i) + vel_flat.scale(ahead);
            let off = flat(p - pin);
            let most = spec.reach * max_f32(1.0, pin.y - rig.sole_offset_m - ground(p.x, p.z).height_m);
            if off.dot(fwd) > 0.0 && off.len() > most {
                p = Vec3::new(pin.x, p.y, pin.z) + off.normalize_or_zero().scale(most);
            }
            let x = clamp_f32(p.x, terrain.x_min + 1.5, terrain.x_max - 1.5);
            let z = clamp_f32(p.z, terrain.z_min, terrain.z_max);
            obstacles.project_outside_solids(x, z, rig.foot_radius_m, rig.max_step_height_m)
        };

        // Which foot is furthest from where it belongs.
        let stray = [0, 1].map(|i| {
            let (x, z) = place(i, 0.0, gait.legs[1 - i].world_pos);
            let leg = &gait.legs[i];
            let off = flat(leg.world_pos - Vec3::new(x, 0.0, z)).len();
            (off, abs_f32(wrap_angle_f32(yaw - leg.foot_yaw)))
        });
        let astray = |limit: f32| stray.iter().any(|&(off, turn)| off > limit || turn > limit * 0.6);

        // Comes down on both feet, and steps again once they have stopped the fall.
        let landed = core::mem::replace(&mut self.flying, false);
        if !self.stepping && !landed && !braced && (moving || astray(0.60)) {
            // The foot further behind goes first, or the one on the side the body moves to.
            let score = |i: usize| {
                let side = if i == 0 { -1.0 } else { 1.0 };
                let behind = if speed > 0.35 { (at - gait.legs[i].world_pos).dot(vel_flat) / speed } else { 0.0 };
                stray[i].1 + if behind > 0.5 { behind } else { stray[i].0 } + side * vel_flat.dot(right) * 0.5
            };
            let first = usize::from(score(1) > score(0));
            if duty < 0.5 {
                // At a run one foot swings for the whole of the other's stance.
                self.set_foot_phase(1 - first, 0.0);
            } else {
                self.set_foot_phase(first, duty);
            }
            self.stepping = true;
        }
        if self.stepping {
            self.phase = wrap01(self.phase + dt / (2.0 * step_s));
            if braced {
                for i in 0..2 {
                    if gait.legs[i].mode == FootMode::Planted && self.foot_phase(i) >= duty && self.foot_phase(i) < duty + 0.1 {
                        self.set_foot_phase(i, duty - 1e-3);
                    }
                }
            }
        }

        let mut fastest = 0.0_f32;
        for i in 0..2 {
            let other = gait.legs[1 - i];
            let other_at = if other.mode == FootMode::Swinging { other.target_pos } else { other.world_pos };
            let pin = hip(i);
            let leg = &mut gait.legs[i];
            if leg.mode == FootMode::Disabled || leg.mode == FootMode::PreSwingTransfer {
                leg.mode = FootMode::Planted;
            }
            if leg.mode == FootMode::Planted {
                leg.planted_time += dt;
                let longest = rig.travel.longest_m;
                // The body is about to pass over it, as when it speeds up out of a slow turn, and the
                // other foot is down to take the weight.
                let side = if i == 0 { -1.0 } else { 1.0 };
                let own_side = side * (leg.world_pos - at).dot(right);
                let crossed = moving && other.mode == FootMode::Planted && own_side < 0.6 * spec.keep_m;
                let late = crossed || (longest > 0.0 && leg.ankle(fwd, rig).dist(pin) > longest);
                let phase = self.foot_phase(i);
                if late || (self.stepping && phase >= duty && phase < 0.995) {
                    if late && (phase < duty || !self.stepping) {
                        self.stepping = true;
                        self.set_foot_phase(i, duty);
                    }
                    let swing_s = (1.0 - self.foot_phase(i)) * 2.0 * step_s;
                    lift(leg, i, foot_yaw(swing_s), run, spec, &place, other_at, swing_s, &ground);
                    out.lifted_leg = Some(i as u8);
                } else {
                    let done = if self.stepping { clamp_f32(phase / duty, 0.0, 1.0) } else { 0.0 };
                    stand(leg, done, moving, run, vel_flat, dt, rig, &ground);
                }
            }
            if leg.mode == FootMode::Swinging {
                let left_s = max_f32(dt, (1.0 - self.foot_phase(i)) * 2.0 * step_s);
                leg.swing_t += (1.0 - leg.swing_t) * dt / left_s;
                // The clock has passed the footfall.
                let due = leg.swing_t > 0.5 && self.foot_phase(i) < 0.5 * duty;
                if leg.swing_t < 0.86 && !due {
                    let (x, z) = place(i, left_s, other_at);
                    let follow = 1.0 - exp_f32(-14.0 * dt);
                    leg.target_pos.x = lerp_f32(leg.target_pos.x, x, follow);
                    leg.target_pos.z = lerp_f32(leg.target_pos.z, z, follow);
                    let surf = ground(leg.target_pos.x, leg.target_pos.z);
                    leg.target_pos.y = surf.height_m;
                    leg.target_normal = surf.normal;
                    leg.surface_mat = surf.material;
                    leg.target_yaw = foot_yaw(left_s);
                }
                let landing = due || leg.swing_t >= 0.985;
                // The ground may have dropped away. Then the leg hangs at its full length over the
                // place it is going to until the body has come down far enough.
                let hangs = landing && rig.travel.longest_m > 0.0 && {
                    let (x, z) = if leg.swing_t > 0.985 { place(i, 0.0, other_at) } else { (leg.target_pos.x, leg.target_pos.z) };
                    let surf = ground(x, z);
                    let there = FootState { world_pos: Vec3::new(x, surf.height_m, z), foot_yaw: leg.target_yaw, ..*leg };
                    let most = 0.985 * rig.travel.longest_m;
                    let off = there.ankle(fwd, rig) - pin;
                    let short = off.len() > most;
                    if short {
                        let flat = Vec3::new(off.x, 0.0, off.z);
                        let down = sqrt_f32(max_f32(1.0, most * most - flat.dot(flat)));
                        leg.target_pos = there.world_pos;
                        leg.target_normal = surf.normal;
                        leg.surface_mat = surf.material;
                        leg.swing_t = 0.99;
                        leg.world_pos = there.world_pos + Vec3::new(0.0, max_f32(0.0, -off.y - down), 0.0);
                        self.set_foot_phase(i, 0.0);
                    }
                    short
                };
                if hangs {
                    leg.foot_vel = vel;
                } else if landing {
                    if !due {
                        self.set_foot_phase(i, 0.0);
                    }
                    let stride = flat(leg.target_pos - leg.start_pos);
                    let (foot_fwd, _) = sim_heading_basis(leg.target_yaw);
                    leg.mode = FootMode::Planted;
                    leg.swing_t = 0.0;
                    leg.planted_time = 0.0;
                    leg.world_pos = leg.target_pos;
                    leg.world_normal = leg.target_normal;
                    leg.foot_yaw = leg.target_yaw;
                    leg.foot_vel = Vec3::ZERO;
                    leg.heel_lift_m = 0.0;
                    out.planted = Some(FootPlantEvent {
                        leg_idx: i as u8,
                        intensity: clamp_f32(0.40 + speed / 16.0, 0.40, 1.30),
                        pos_sim: leg.world_pos,
                        normal_sim: leg.world_normal,
                        surface_mat: leg.surface_mat,
                        move_sign: if stride.dot(foot_fwd) >= -0.05 { 1.0 } else { -1.0 },
                    });
                } else {
                    swing(leg, vel_flat, run, dt);
                    leg.pass_around(other_at, smootherstep_f32(leg.swing_t), rig.travel.pass_m * (1.0 - run));
                    // Leans in no further when folded than it does on the ground, so the knee clears
                    // the body as it passes.
                    let side = if i == 0 { -1.0 } else { 1.0 };
                    let own = side * (leg.world_pos - at).dot(right);
                    let drop = clamp_f32((pin.y - rig.sole_offset_m - leg.world_pos.y) / hip_m, 0.0, 1.0);
                    let least = lerp_f32(rig.hip_lat_m, spec.keep_m, drop);
                    let ease = smoothstep_f32(clamp_f32(leg.swing_t * 4.0, 0.0, 1.0));
                    leg.world_pos = leg.world_pos + right.scale(side * max_f32(0.0, least - own) * ease);
                    // No higher than the leg can fold, and never into the ground.
                    let ceiling = pin.y - rig.sole_offset_m - rig.travel.shortest_m;
                    let off = flat(leg.world_pos - pin);
                    let ahead = if off.dot(fwd) > 0.0 { off.len() } else { 0.0 };
                    let ceiling = min_f32(ceiling, pin.y - rig.sole_offset_m - ahead / spec.reach);
                    let floor = ground(leg.world_pos.x, leg.world_pos.z).height_m;
                    leg.world_pos.y = max_f32(min_f32(leg.world_pos.y, ceiling), floor);
                    fastest = max_f32(fastest, flat(leg.target_pos - leg.start_pos).len() / max_f32(0.18, leg.swing_duration));
                }
            }
        }

        // Stops once both feet are down where they belong.
        let down = gait.legs.iter().all(|leg| leg.mode == FootMode::Planted);
        if self.stepping && !moving && down && !astray(0.45) {
            self.stepping = false;
        }

        // A foot takes the load fast and lets it go slowly. Over a whole step the pushes add up to
        // the weight.
        let peak = step_s / PULSE_MEAN / max_f32(0.05, 2.0 * step_s * duty);
        self.push = [0, 1].map(|i| {
            if gait.legs[i].mode != FootMode::Planted {
                0.0
            } else if self.stepping {
                max_f32(0.02, peak * sin_f32(PI * pow_f32(clamp_f32(self.foot_phase(i) / duty, 0.0, 1.0), 0.75)))
            } else {
                0.5
            }
        });
        gait.transfer.active = false;
        gait.active_swing_speed = lerp_f32(gait.active_swing_speed, fastest, 1.0 - exp_f32(-12.0 * dt));
        gait.leg_servo_speed_rad_s =
            clamp_f32(gait.active_swing_speed * 0.35 + abs_f32(yaw_rate) * 0.65, 0.0, 8.0);
        out
    }
}

/// The pitch that lays a foot flat on its ground.
fn ground_pitch(normal: Vec3, foot_yaw: f32) -> f32 {
    let (f, _) = sim_heading_basis(foot_yaw);
    clamp_f32(
        -atan2_f32(normal.x * f.x + normal.z * f.z, max_f32(0.15, normal.y)) * 0.85,
        -0.42,
        0.42,
    )
}

/// 1 for a foot that travels the way it points, -1 for one going backwards, less for a sidestep.
fn heading_share(vel: Vec3, foot_yaw: f32) -> f32 {
    let (f, _) = sim_heading_basis(foot_yaw);
    clamp_f32(vel.dot(f) / max_f32(1.0, vel.len()), -1.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn lift(
    leg: &mut FootState,
    i: usize,
    yaw: f32,
    run: f32,
    spec: &RunSpec,
    place: &impl Fn(usize, f32, Vec3) -> (f32, f32),
    other: Vec3,
    swing_s: f32,
    ground: &impl Fn(f32, f32) -> strata_physics::TerrainSample,
) {
    let start = leg.world_pos;
    let (x, z) = place(i, swing_s, other);
    let surf = ground(x, z);
    let mut over = max_f32(start.y, surf.height_m);
    for u in [0.2, 0.35, 0.5, 0.65, 0.8] {
        over = max_f32(over, ground(lerp_f32(start.x, x, u), lerp_f32(start.z, z, u)).height_m);
    }
    leg.mode = FootMode::Swinging;
    leg.swing_t = 0.0;
    leg.swing_duration = swing_s;
    leg.start_pos = start;
    leg.start_yaw = leg.foot_yaw;
    leg.start_pitch = leg.foot_pitch;
    leg.target_pos = Vec3::new(x, surf.height_m, z);
    leg.target_normal = surf.normal;
    leg.surface_mat = surf.material;
    leg.target_yaw = yaw;
    let clear = over - 0.5 * (start.y + surf.height_m) + 0.44;
    leg.arc_clearance_m = clamp_f32(max_f32(lerp_f32(spec.lift_m[0], spec.lift_m[1], run), clear), 0.3, 2.6);
}

/// Flat at first, then the heel comes up and the foot pushes off over its toes.
#[allow(clippy::too_many_arguments)]
fn stand(
    leg: &mut FootState,
    done: f32,
    moving: bool,
    run: f32,
    vel: Vec3,
    dt: f32,
    rig: &LegRigSpec,
    ground: &impl Fn(f32, f32) -> strata_physics::TerrainSample,
) {
    let slope = ground_pitch(leg.world_normal, leg.foot_yaw);
    let along = heading_share(vel, leg.foot_yaw);
    let roll = if moving { smoothstep_f32(clamp_f32((done - 0.55) / 0.45, 0.0, 1.0)) } else { 0.0 };
    let toe_off = roll * lerp_f32(0.16, 0.34, run) * along;
    let ease = 1.0 - exp_f32(-22.0 * dt);
    leg.foot_pitch = lerp_f32(leg.foot_pitch, slope + toe_off, ease);
    leg.foot_pitch_vel = 0.0;
    leg.heel_lift_m = lerp_f32(leg.heel_lift_m, abs_f32(sin_f32(toe_off)) * 0.62, ease);
    let (f, _) = sim_heading_basis(leg.foot_yaw);
    let tip = |reach: f32| ground(leg.world_pos.x + f.x * reach, leg.world_pos.z + f.z * reach).height_m;
    let front = atan2_f32(leg.world_pos.y - tip(rig.toe_front_len_m), rig.toe_front_len_m);
    let back = -atan2_f32(leg.world_pos.y - tip(-rig.toe_back_len_m), rig.toe_back_len_m);
    leg.toe_front_ang = lerp_f32(leg.toe_front_ang, clamp_f32(0.6 * front + 0.4 * slope, -0.45, 0.45), ease);
    let back = clamp_f32(0.6 * back + 0.4 * slope, -0.45, 0.45) - roll * 0.24 * along;
    leg.toe_back_ang = lerp_f32(leg.toe_back_ang, back, ease);
}

/// Folds up behind, comes through tucked, and reaches out for the ground.
fn swing(leg: &mut FootState, vel: Vec3, run: f32, dt: f32) {
    let t = clamp_f32(leg.swing_t, 0.0, 1.0);
    let h = smootherstep_f32(t);
    // The foot is highest a little before halfway, so it falls away behind and lands softly.
    let u = pow_f32(t, lerp_f32(1.0, 0.82, run));
    let up = pow_f32(max_f32(0.0, sin_f32(PI * u)), 0.9);
    leg.world_pos.x = lerp_f32(leg.start_pos.x, leg.target_pos.x, h);
    leg.world_pos.z = lerp_f32(leg.start_pos.z, leg.target_pos.z, h);
    leg.world_pos.y = lerp_f32(leg.start_pos.y, leg.target_pos.y, h) + up * leg.arc_clearance_m;
    leg.foot_yaw = lerp_angle_f32(leg.start_yaw, leg.target_yaw, h);
    leg.heel_lift_m *= exp_f32(-14.0 * dt);
    let along = heading_share(vel, leg.foot_yaw);
    // Toes trail after push-off and come up again before the landing.
    let trail = sin_f32(PI * clamp_f32(t / 0.54, 0.0, 1.0)) * lerp_f32(0.22, 0.66, run);
    let reach = sin_f32(PI * clamp_f32((t - 0.50) / 0.50, 0.0, 1.0)) * lerp_f32(0.10, 0.24, run);
    let flat = lerp_f32(leg.start_pitch, ground_pitch(leg.target_normal, leg.foot_yaw), smoothstep_f32(t));
    leg.foot_pitch = lerp_f32(leg.foot_pitch, flat + (trail - reach) * along, 1.0 - exp_f32(-24.0 * dt));
    leg.foot_pitch_vel = 0.0;
    let hang = sin_f32(PI * t);
    let ease = 1.0 - exp_f32(-14.0 * dt);
    leg.toe_front_ang = lerp_f32(leg.toe_front_ang, leg.foot_pitch * 0.35 + 0.42 * hang, ease);
    leg.toe_back_ang = lerp_f32(leg.toe_back_ang, leg.foot_pitch * 0.35 - 0.44 * hang, ease);
}

/// A leap: the legs push out straight, tuck with one ahead of the other, then reach down.
#[allow(clippy::too_many_arguments)]
fn fly(
    leg: &mut FootState,
    i: usize,
    hip: Vec3,
    vel: Vec3,
    fwd: Vec3,
    yaw: f32,
    dt: f32,
    most_ahead: f32,
    rig: &LegRigSpec,
    ground: &impl Fn(f32, f32) -> strata_physics::TerrainSample,
) {
    let (stand, vy) = (rig.stand_waist_y_m + rig.hip_up_m, vel.y);
    let lead = i == 1;
    let (reach, sweep, pitch) = if vy > 7.5 {
        (1.0, if lead { -0.5 } else { -1.3 }, 0.55)
    } else if vy > -2.5 {
        (0.72, if lead { 0.9 } else { -0.7 }, 0.40)
    } else {
        (0.97, if lead { 0.9 } else { -0.1 }, 0.10)
    };
    let at = hip + fwd.scale(sweep);
    let target = Vec3::new(at.x, max_f32(ground(at.x, at.z).height_m, hip.y - reach * stand), at.z);
    // Damped against the body, which carries the legs along.
    let pull = (target - leg.world_pos).scale(190.0) + (vel - leg.foot_vel).scale(25.0);
    leg.foot_vel = leg.foot_vel + pull.scale(dt);
    leg.world_pos = leg.world_pos + leg.foot_vel.scale(dt);
    let longest = max_f32(1.0, rig.travel.longest_m - 0.1);
    let off = leg.world_pos - hip;
    if off.len() > longest {
        leg.world_pos = hip + off.normalize_or_zero().scale(longest);
    }
    let ahead = max_f32(0.0, (leg.world_pos - hip).dot(fwd));
    let ceiling = hip.y - rig.sole_offset_m - max_f32(rig.travel.shortest_m, ahead / most_ahead);
    if leg.world_pos.y > ceiling {
        leg.world_pos.y = ceiling;
        leg.foot_vel.y = min_f32(vy, leg.foot_vel.y);
    }
    let surf = ground(leg.world_pos.x, leg.world_pos.z);
    if leg.world_pos.y < surf.height_m {
        leg.world_pos.y = surf.height_m;
        leg.foot_vel.y = max_f32(0.0, leg.foot_vel.y);
    }
    leg.world_normal = surf.normal;
    leg.surface_mat = surf.material;
    leg.foot_yaw = yaw;
    leg.swing_t = 0.0;
    leg.heel_lift_m = 0.0;
    leg.foot_pitch_vel = 0.0;
    let ease = 1.0 - exp_f32(-9.0 * dt);
    leg.foot_pitch = lerp_f32(leg.foot_pitch, pitch, ease);
    leg.toe_front_ang = lerp_f32(leg.toe_front_ang, 0.42, ease);
    leg.toe_back_ang = lerp_f32(leg.toe_back_ang, -0.44, ease);
}
