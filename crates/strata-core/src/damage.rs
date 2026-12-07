use crate::math::clamp_f32;
#[repr(u8)]
#[derive(Copy, Clone, Eq, PartialEq, Debug, Default)]
pub enum PartState {
    #[default]
    S0Intact = 0,
    S1Damaged = 1,
    S2Crippled = 2,
    S3Detached = 3,
}

impl PartState {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v & 0b11 {
            0 => Self::S0Intact,
            1 => Self::S1Damaged,
            2 => Self::S2Crippled,
            _ => Self::S3Detached,
        }
    }
}
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SlotRuntime {
    pub hp_q16: u16,
    pub max_hp: u16,
    pub locked_angle_i8: i8,

    pub state_and_flags: u8,
}

impl SlotRuntime {
    #[inline]
    pub const fn new(max_hp: u16) -> Self {
        Self {
            hp_q16: max_hp,
            max_hp,
            locked_angle_i8: 0,
            state_and_flags: PartState::S0Intact as u8,
        }
    }

    #[inline]
    pub fn hp_ratio(self) -> f32 {
        if self.max_hp == 0 {
            0.0
        } else {
            clamp_f32(self.hp_q16 as f32 / self.max_hp as f32, 0.0, 1.0)
        }
    }

    #[inline]
    pub const fn part_state(self) -> PartState {
        PartState::from_u8(self.state_and_flags & 0b11)
    }

    #[inline]
    pub fn set_part_state(&mut self, st: PartState) {
        self.state_and_flags = (self.state_and_flags & !0b11) | (st as u8);
    }
}

pub struct LocalizedDamageState<const N: usize> {
    pub slots: [SlotRuntime; N],
    pub flags: u64,
}
#[derive(Clone, Copy, Default)]
pub struct ScarDecal {
    pub owner: u32,
    pub generation: u32,
    pub position: crate::Vec3,
    pub normal: crate::Vec3,
    pub radius: f32,
    pub heat: f32,
    pub age: f32,
}
pub struct ScarDecalRing<const M: usize> {
    entries: [ScarDecal; M],
    written: usize,
    start: usize,
}
impl<const M: usize> Default for ScarDecalRing<M> {
    fn default() -> Self {
        Self {
            entries: [ScarDecal::default(); M],
            written: 0,
            start: 0,
        }
    }
}
impl<const M: usize> ScarDecalRing<M> {
    pub fn push(&mut self, value: ScarDecal) {
        if M == 0 {
            return;
        }
        self.entries[(self.start + self.written) % M] = value;
        if self.written == M {
            self.start = (self.start + 1) % M
        } else {
            self.written += 1
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &ScarDecal> {
        (0..self.written).map(|i| &self.entries[(self.start + i) % M])
    }
}
