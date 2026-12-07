use strata_core::{math::sqrt_f32, DetHasher, Vec3};
#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum TowLinkState {
    #[default]
    None = 0,
    Slack = 1,
    Taut = 2,
    Snapped = 3,
}

#[derive(Copy, Clone, Debug)]
pub struct TowState {
    pub state: TowLinkState,
    pub rest_len_m: f32,
    pub len_m: f32,
    pub strain_rate: f32,
    pub tension_kn: f32,
    pub fatigue_01: f32,
    pub reel_cmd: i8,
    pub reel_mps: f32,
    pub towed_slip: bool,
    pub towed_speed: f32,
    pub counter_lean_pitch: f32,
    pub counter_lean_roll: f32,
    pub tau_drag: f32,
    pub anchor_gl: Vec3,
    pub eye_gl: Vec3,
    pub was_taut_above_20pct: bool,
    pub scrape_timer: f32,
    pub clutch_cue_cd: f32,
    pub snap_display_timer: f32,
    pub towed_yaw_vel: f32,
    pub towed_pitch_target: f32,
    pub is_being_towed: bool,
    pub groan_cd: f32,
}

impl Default for TowState {
    fn default() -> Self {
        Self {
            state: TowLinkState::None,
            rest_len_m: 12.0,
            len_m: 0.0,
            strain_rate: 0.0,
            tension_kn: 0.0,
            fatigue_01: 0.0,
            reel_cmd: 0,
            reel_mps: 0.0,
            towed_slip: false,
            towed_speed: 0.0,
            counter_lean_pitch: 0.0,
            counter_lean_roll: 0.0,
            tau_drag: 0.0,
            anchor_gl: Vec3::ZERO,
            eye_gl: Vec3::ZERO,
            was_taut_above_20pct: false,
            scrape_timer: 0.0,
            clutch_cue_cd: 0.0,
            snap_display_timer: 0.0,
            towed_yaw_vel: 0.0,
            towed_pitch_target: 0.0,
            is_being_towed: false,
            groan_cd: 0.0,
        }
    }
}

impl TowState {
    pub fn hash_into(&self, h: &mut DetHasher) {
        h.write_u32(self.state as u32);
        h.write_f32(self.rest_len_m);
        h.write_f32(self.len_m);
        h.write_f32(self.tension_kn);
        h.write_f32(self.fatigue_01);
        h.write_u32(self.reel_cmd as i32 as u32);
        h.write_u32(self.towed_slip as u32);
        h.write_f32(self.towed_speed);
        h.write_f32(self.counter_lean_pitch);
        h.write_f32(self.counter_lean_roll);
        h.write_f32(self.towed_yaw_vel);
        h.write_f32(self.towed_pitch_target);
        h.write_u32(self.is_being_towed as u32);
    }

    pub fn clear_link(&mut self) {
        self.state = TowLinkState::None;
        self.tension_kn = 0.0;
        self.strain_rate = 0.0;
        self.towed_slip = false;
        self.towed_speed = 0.0;
        self.counter_lean_pitch = 0.0;
        self.counter_lean_roll = 0.0;
        self.tau_drag = 0.0;
        self.reel_cmd = 0;
        self.reel_mps = 0.0;
        self.was_taut_above_20pct = false;
        self.fatigue_01 = 0.0;
    }
}
#[derive(Copy, Clone, Debug, Default)]
pub struct TowerDriveIntent {
    pub des_vx: f32,
    pub des_vz: f32,
    pub is_braced: bool,
    pub bypass_ground_drive: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum TowEvent {
    Slack,
    Tension(f32),
    Released,
    ClutchSlip { payout_m: f32 },
    Snap { tension_n: f32, fatigue: f32 },
}
pub fn cable_tension(extension: f32, rate: f32, stiffness: f32, damping: f32) -> f32 {
    if extension <= 0.0 {
        0.0
    } else {
        (stiffness * extension + damping * rate).max(0.0)
    }
}
pub fn apply_impulse(velocity: &mut Vec3, impulse: Vec3, inverse_mass: f32) {
    *velocity = *velocity + impulse.scale(inverse_mass);
}

#[derive(Clone, Debug)]
pub struct TowEventBuf<const N: usize = 8> {
    pub items: [TowEvent; N],
    pub len: usize,
    pub dropped: u32,
}

impl<const N: usize> Default for TowEventBuf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> TowEventBuf<N> {
    pub const fn new() -> Self {
        Self {
            items: [TowEvent::Slack; N],
            len: 0,
            dropped: 0,
        }
    }

    pub fn push(&mut self, event: TowEvent) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = event;
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }

    pub fn as_slice(&self) -> &[TowEvent] {
        &self.items[..self.len]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TowBodyKey {
    pub id: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct TowGround {
    pub static_friction: f32,
    pub kinetic_friction: f32,
    pub viscous_drag: f32,
    pub normal: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct TowBody {
    pub key: TowBodyKey,
    pub mass_kg: f32,
    pub position: Vec3,
    pub velocity: Vec3,
    /// World-oriented offset from the center. Refresh it when the body turns.
    pub socket_offset: Vec3,
    pub ground: Option<TowGround>,
}

impl TowBody {
    fn valid(self) -> bool {
        self.mass_kg.is_finite()
            && self.mass_kg > 0.0
            && self.mass_kg.recip().is_finite()
            && self.position.is_finite()
            && self.velocity.is_finite()
            && self.socket_offset.is_finite()
            && self.ground.is_none_or(|ground| {
                ground.normal.is_finite()
                    && [
                        ground.static_friction,
                        ground.kinetic_friction,
                        ground.viscous_drag,
                    ]
                    .into_iter()
                    .all(|coefficient| coefficient.is_finite() && coefficient >= 0.0)
            })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TowConfig {
    pub rated_force_n: f32,
    pub min_length_m: f32,
    pub max_drum_length_m: f32,
    pub reel_speed_mps: f32,
    pub clutch_damping: f32,
    pub omega: f32,
    pub zeta: f32,
    pub drive_power_w: f32,
    pub gravity: f32,
}

impl Default for TowConfig {
    fn default() -> Self {
        Self {
            rated_force_n: 100_000.0,
            min_length_m: 7.5,
            max_drum_length_m: 18.0,
            reel_speed_mps: 0.6,
            clutch_damping: 12_000.0,
            omega: 7.0,
            zeta: 0.55,
            drive_power_w: 700_000.0,
            gravity: 9.81,
        }
    }
}

impl TowConfig {
    fn valid(self) -> bool {
        self.rated_force_n > 0.0
            && self.clutch_damping > 0.0
            && self.max_drum_length_m >= self.min_length_m
            && [
                self.rated_force_n,
                self.min_length_m,
                self.max_drum_length_m,
                self.reel_speed_mps,
                self.clutch_damping,
                self.omega,
                self.zeta,
                self.drive_power_w,
                self.gravity,
            ]
            .into_iter()
            .all(|v| v.is_finite() && v >= 0.0)
    }
}

/// A live cable bound to exact body generations.
pub struct TowConstraint {
    pub state: TowState,
    config: TowConfig,
    ends: Option<[TowBodyKey; 2]>,
}

impl TowConstraint {
    pub fn new(config: TowConfig) -> Option<Self> {
        config.valid().then(|| Self {
            state: TowState::default(),
            config,
            ends: None,
        })
    }

    pub fn latch(&mut self, tower: &TowBody, payload: &TowBody, rest_length: f32) -> bool {
        if !tower.valid()
            || !payload.valid()
            || tower.key == payload.key
            || !rest_length.is_finite()
        {
            return false;
        }
        self.ends = Some([tower.key, payload.key]);
        self.state.clear_link();
        self.state.state = TowLinkState::Slack;
        self.state.rest_len_m =
            rest_length.clamp(self.config.min_length_m, self.config.max_drum_length_m);
        true
    }

    pub fn release<const N: usize>(&mut self, events: &mut TowEventBuf<N>) {
        if self.ends.take().is_some() {
            self.state.clear_link();
            events.push(TowEvent::Released);
        }
    }

    pub fn step_2x120hz<const N: usize>(
        &mut self,
        tower: &mut TowBody,
        payload: &mut TowBody,
        intent: TowerDriveIntent,
        events: &mut TowEventBuf<N>,
    ) {
        for _ in 0..2 {
            self.step_120hz(tower, payload, intent, events);
        }
    }

    /// Integrates linked endpoints for one fixed step. If it snaps during
    /// this step the bodies still advance, with the cable impulse set to zero.
    pub fn step_120hz<const N: usize>(
        &mut self,
        tower: &mut TowBody,
        payload: &mut TowBody,
        intent: TowerDriveIntent,
        events: &mut TowEventBuf<N>,
    ) {
        let Some(ends) = self.ends else {
            return;
        };
        if ends != [tower.key, payload.key]
            || !tower.valid()
            || !payload.valid()
            || !self.state.rest_len_m.is_finite()
            || !self.state.fatigue_01.is_finite()
        {
            self.release(events);
            return;
        }
        let h = crate::FIXED_SUBSTEP_SECONDS;
        let a = tower.position + tower.socket_offset;
        let b = payload.position + payload.socket_offset;
        let delta = b - a;
        let len = delta.len();
        let direction = delta.normalize_or_zero();
        let rate = (payload.velocity - tower.velocity).dot(direction);
        let c = self.config;
        let prev_length = self.state.rest_len_m;
        let mut rest = (prev_length
            + f32::from(self.state.reel_cmd.signum()) * c.reel_speed_mps * h)
            .clamp(c.min_length_m, c.max_drum_length_m);
        let extension = len - rest;
        let inv_reduced_mass = tower.mass_kg.recip() + payload.mass_kg.recip();
        let stiffness = c.omega * c.omega / inv_reduced_mass;
        let damping = (extension / 0.4).clamp(0.0, 1.0) * 2.0 * c.zeta * c.omega / inv_reduced_mass;
        let raw = cable_tension(extension, rate, stiffness, damping);
        let threshold = 0.8 * c.rated_force_n;
        let mut tension = raw;
        if tension > threshold && rest < c.max_drum_length_m {
            let payout_speed = ((raw - threshold) / (c.clutch_damping + damping))
                .min((c.max_drum_length_m - rest) / h);
            tension = raw - payout_speed * damping;
            rest = (rest + payout_speed * h).min(c.max_drum_length_m);
            if payout_speed > 0.0 {
                events.push(TowEvent::ClutchSlip {
                    payout_m: payout_speed * h,
                });
            }
        }

        let ratio = tension / c.rated_force_n;
        let over = (ratio - 0.9).max(0.0);
        self.state.fatigue_01 = (self.state.fatigue_01 + over * over * h * 4.0).min(1.0);
        self.state.anchor_gl = a.sim_to_gl();
        self.state.eye_gl = b.sim_to_gl();
        self.state.len_m = len;
        self.state.rest_len_m = rest;
        self.state.reel_mps = (rest - prev_length) / h;
        self.state.strain_rate = rate / rest.max(1.0);
        if ratio >= 1.25 || self.state.fatigue_01 >= 1.0 {
            events.push(TowEvent::Snap {
                tension_n: tension,
                fatigue: self.state.fatigue_01,
            });
            self.state.state = TowLinkState::Snapped;
            self.ends = None;
            tension = 0.0;
        } else if tension == 0.0 {
            if self.state.state != TowLinkState::Slack {
                events.push(TowEvent::Slack);
            }
            self.state.state = TowLinkState::Slack;
        } else {
            self.state.state = TowLinkState::Taut;
            events.push(TowEvent::Tension(tension));
        }

        if !intent.bypass_ground_drive {
            drive_tower(tower, intent, c, direction.y * tension, h);
        }
        let impulse = direction.scale(tension * h);
        apply_impulse(&mut tower.velocity, impulse, tower.mass_kg.recip());
        apply_impulse(&mut payload.velocity, -impulse, payload.mass_kg.recip());
        self.state.towed_slip = apply_ground(
            payload,
            c.gravity,
            -direction.y * tension,
            self.state.towed_slip,
            h,
        );
        tower.position = tower.position + tower.velocity.scale(h);
        payload.position = payload.position + payload.velocity.scale(h);
        self.state.tension_kn = tension * 0.001;
        self.state.towed_speed = payload.velocity.len();
    }
}

fn drive_tower(
    tower: &mut TowBody,
    intent: TowerDriveIntent,
    c: TowConfig,
    up_force: f32,
    dt: f32,
) {
    let Some(ground) = tower.ground else { return };
    let horizontal = Vec3::new(tower.velocity.x, 0.0, tower.velocity.z);
    let speed = horizontal.len();
    let load = normal_force(tower.mass_kg, c.gravity, up_force);
    let friction =
        ground.static_friction.max(0.0) * if intent.is_braced { 1.10 / 0.75 } else { 1.0 };
    let force = (friction * load).min(c.drive_power_w / speed.max(1.0));
    let target = Vec3::new(intent.des_vx, 0.0, intent.des_vz);
    if target.is_finite() {
        let delta = target - horizontal;
        let gain = 4.4f32.max(force / (tower.mass_kg * target.len().max(0.25)));
        let max_change = force * dt / tower.mass_kg;
        let change = delta.scale((gain * dt).min(1.0));
        tower.velocity =
            tower.velocity + change.scale((max_change / change.len().max(1e-6)).min(1.0));
    }
}

fn normal_force(mass: f32, gravity: f32, upward_force: f32) -> f32 {
    let weight = mass * gravity;
    (weight - upward_force).max(0.2 * weight)
}

fn apply_ground(
    body: &mut TowBody,
    gravity: f32,
    upward_force: f32,
    sliding: bool,
    dt: f32,
) -> bool {
    let Some(ground) = body.ground else {
        return false;
    };
    let load = normal_force(body.mass_kg, gravity, upward_force);
    let scale = dt / body.mass_kg;
    let mut velocity = Vec3::new(body.velocity.x, 0.0, body.velocity.z);
    velocity = velocity + Vec3::new(ground.normal.x, 0.0, ground.normal.z).scale(gravity * dt);
    let speed = sqrt_f32(velocity.len_sq());
    let limit = if sliding {
        ground.kinetic_friction
    } else {
        ground.static_friction
    }
    .max(0.0);
    let next = if speed <= scale * limit * load || speed == 0.0 {
        Vec3::ZERO
    } else {
        let dry = (1.0 - scale * ground.kinetic_friction.max(0.0) * load / speed).max(0.0);
        velocity.scale(dry * (1.0 - ground.viscous_drag.max(0.0) * dt).max(0.0))
    };
    body.velocity.x = next.x;
    body.velocity.z = next.z;
    next != Vec3::ZERO
}
