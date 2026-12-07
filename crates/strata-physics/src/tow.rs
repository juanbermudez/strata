use strata_core::{DetHasher, Vec3};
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
