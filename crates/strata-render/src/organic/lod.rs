//! Adjacent mesh LOD transitions driven by presentation time.

use super::{ViewKind, ViewTime};
use crate::deform::{DeformAllocation, DeformArena};
use strata_asset::LodRange48B;

pub const LOD_REFINE_PX: f32 = 1.15;
pub const LOD_COARSEN_PX: f32 = 0.85;
pub const LOD_FADE_MICROS: u64 = 180_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LodDrawDecision {
    Steady(u8),
    Crossfade { resident: u8, target: u8, t: f32 },
}

impl LodDrawDecision {
    /// Shadows, shells, cards and mirrors all switch together.
    pub fn single_lod(self) -> u8 {
        match self {
            Self::Steady(lod) => lod,
            Self::Crossfade {
                resident,
                target,
                t,
            } => {
                if t < 0.5 {
                    resident
                } else {
                    target
                }
            }
        }
    }

    pub fn for_view(self, view: ViewKind, portrait_lod: Option<u8>) -> Self {
        match view {
            ViewKind::Main => self,
            ViewKind::Mirror => Self::Steady(self.single_lod()),
            ViewKind::Portrait { .. } => Self::Steady(portrait_lod.unwrap_or(0)),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Transition {
    target: u8,
    /// Reversing shortly after clock origin can put the new start before zero.
    start_us: i128,
}

#[derive(Clone, Copy, Debug)]
pub struct LodState {
    resident: u8,
    transition: Option<Transition>,
}

fn select_lod(current: u8, errors_px: &[f32]) -> u8 {
    let c = usize::from(current);
    if c > 0 && errors_px.get(c).is_some_and(|&e| e > LOD_REFINE_PX) {
        return current - 1;
    }
    if errors_px.get(c + 1).is_some_and(|&e| e < LOD_COARSEN_PX) {
        return current.saturating_add(1);
    }
    current
}

impl LodState {
    pub fn new(resident: u8) -> Self {
        Self {
            resident,
            transition: None,
        }
    }

    /// Advance once per main view, using display-pixel errors in LOD order.
    /// Keep both slots live until the last draw using them has been submitted.
    pub fn update(
        &mut self,
        now: ViewTime,
        errors_px: &[f32],
        reserve_pair: impl FnOnce(u8, u8) -> bool,
    ) -> LodDrawDecision {
        let now = i128::from(now.micros);
        let duration = i128::from(LOD_FADE_MICROS);
        let Some(fade) = &mut self.transition else {
            let target = select_lod(self.resident, errors_px);
            if target != self.resident && reserve_pair(self.resident, target) {
                self.transition = Some(Transition {
                    target,
                    start_us: now,
                });
            }
            return LodDrawDecision::Steady(self.resident);
        };

        let mut elapsed = (now - fade.start_us).clamp(0, duration);
        if elapsed < duration && select_lod(fade.target, errors_px) == self.resident {
            std::mem::swap(&mut self.resident, &mut fade.target);
            elapsed = duration - elapsed;
            fade.start_us = now - elapsed;
        }
        if elapsed == duration {
            self.resident = fade.target;
            self.transition = None;
            return LodDrawDecision::Steady(self.resident);
        }
        if elapsed == 0 {
            return LodDrawDecision::Steady(self.resident);
        }
        let u = elapsed as f64 / duration as f64;
        let t = (u * u * (3.0 - 2.0 * u)) as f32;
        LodDrawDecision::Crossfade {
            resident: self.resident,
            target: fade.target,
            t: t.min(1.0 - f32::EPSILON / 2.0),
        }
    }
}

/// Reserve the resident first so arena pressure always preserves it.
/// The caller releases obsolete slots after submission, including on reversal.
pub fn reserve_lod_pair(
    arena: &mut DeformArena,
    key: u64,
    lods: &[LodRange48B],
    resident: u8,
    target: u8,
) -> bool {
    for lod in [resident, target] {
        let Some(range) = lods.get(usize::from(lod)) else {
            return false;
        };
        if range.vertex_count == 0
            || matches!(
                arena.allocate(key, lod, range.vertex_count, Some(resident)),
                DeformAllocation::Full { .. }
            )
        {
            return false;
        }
    }
    true
}
