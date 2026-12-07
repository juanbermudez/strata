//! `Bitboard64` (`Planar8x8` & `Volumetric4x4x4`) and 16-byte `BuildingState16B`
//! with bit-parallel flood-fill unsupported block shedding.

use core::marker::PhantomData;

/// Marker trait for 64-cell structural bitboard topologies.
pub trait BitboardLayout: Copy + Clone + core::fmt::Debug + Default + Eq + PartialEq {
    const IS_VOLUMETRIC: bool;
    const GROUND_MASK: u64;

    /// Returns the bitmask of all cells connected to `GROUND_MASK` within `occupancy`.
    fn supported_mask(occupancy: u64) -> u64;
}

/// 8x8 planar facade / jersey-barricade grid (`y = 0` ground row, `x = 0..8`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Planar8x8;

const P8_COL0: u64 = 0x0101_0101_0101_0101;
const P8_COL7: u64 = 0x8080_8080_8080_8080;

impl BitboardLayout for Planar8x8 {
    const IS_VOLUMETRIC: bool = false;
    const GROUND_MASK: u64 = 0x0000_0000_0000_00FF;

    #[inline]
    fn supported_mask(occupancy: u64) -> u64 {
        let mut supported = occupancy & Self::GROUND_MASK;
        loop {
            let up = supported << 8;
            let down = supported >> 8;
            let left = (supported & !P8_COL0) >> 1;
            let right = (supported & !P8_COL7) << 1;
            let next = supported | ((up | down | left | right) & occupancy);
            if next == supported {
                return supported;
            }
            supported = next;
        }
    }
}

/// 4x4x4 volumetric destructible block (`y = 0..4` layers of 16 bits, `z = 0..4` rows of 4 bits, `x = 0..4`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Volumetric4x4x4;

// Within each 16-bit layer: x=0 bits are 0,4,8,12 -> 0x1111; x=3 bits are 3,7,11,15 -> 0x8888
const V4_X0: u64 = 0x1111_1111_1111_1111;
const V4_X3: u64 = 0x8888_8888_8888_8888;
// Within each 16-bit layer: z=0 bits are 0..3 -> 0x000F; z=3 bits are 12..15 -> 0xF000
const V4_Z0: u64 = 0x000F_000F_000F_000F;
const V4_Z3: u64 = 0xF000_F000_F000_F000;

impl BitboardLayout for Volumetric4x4x4 {
    const IS_VOLUMETRIC: bool = true;
    const GROUND_MASK: u64 = 0x0000_0000_0000_FFFF;

    #[inline]
    fn supported_mask(occupancy: u64) -> u64 {
        let mut supported = occupancy & Self::GROUND_MASK;
        loop {
            let up = supported << 16;
            let down = supported >> 16;
            let z_neg = (supported & !V4_Z0) >> 4;
            let z_pos = (supported & !V4_Z3) << 4;
            let x_neg = (supported & !V4_X0) >> 1;
            let x_pos = (supported & !V4_X3) << 1;
            let next = supported | ((up | down | z_neg | z_pos | x_neg | x_pos) & occupancy);
            if next == supported {
                return supported;
            }
            supported = next;
        }
    }
}

/// Zero-allocation 64-bit structural occupancy bitboard parameterized by layout.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Bitboard64<L: BitboardLayout = Planar8x8> {
    pub bits: u64,
    _marker: PhantomData<L>,
}

impl<L: BitboardLayout> Bitboard64<L> {
    #[inline]
    pub const fn full() -> Self {
        Self {
            bits: u64::MAX,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub const fn empty() -> Self {
        Self {
            bits: 0,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub const fn from_bits(bits: u64) -> Self {
        Self {
            bits,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub const fn count_ones(self) -> u32 {
        self.bits.count_ones()
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.bits == 0
    }

    /// Flood-fills structural support from `L::GROUND_MASK` and sheds all floating cells.
    /// Returns the bitmask of newly shed (collapsed) cells.
    #[inline]
    pub fn prune_unsupported(&mut self) -> u64 {
        let supported = L::supported_mask(self.bits);
        let shed = self.bits & !supported;
        self.bits = supported;
        shed
    }

    /// Removes `damage_mask` cells and immediately sheds any cells disconnected from the ground.
    /// Returns `(directly_destroyed_mask, collapsed_shed_mask)`.
    #[inline]
    pub fn apply_damage_mask(&mut self, damage_mask: u64) -> (u64, u64) {
        let hit = self.bits & damage_mask;
        self.bits &= !damage_mask;
        let shed = self.prune_unsupported();
        (hit, shed)
    }

    /// Low then high word, matching the GPU storage layout.
    pub const fn to_u32_words(self) -> [u32; 2] {
        [self.bits as u32, (self.bits >> 32) as u32]
    }

    /// Splits the 64-bit occupancy into 4 lossless `u16` words (100% exact inside IEEE-754 `f32`).
    #[inline]
    pub const fn to_u16_words(self) -> [u16; 4] {
        [
            (self.bits & 0xFFFF) as u16,
            ((self.bits >> 16) & 0xFFFF) as u16,
            ((self.bits >> 32) & 0xFFFF) as u16,
            ((self.bits >> 48) & 0xFFFF) as u16,
        ]
    }
}

impl Bitboard64<Planar8x8> {
    #[inline]
    pub const fn bit_index(x: u8, y: u8) -> u32 {
        ((y as u32) << 3) | (x as u32)
    }

    #[inline]
    pub fn is_set(self, x: u8, y: u8) -> bool {
        if x >= 8 || y >= 8 {
            return false;
        }
        (self.bits & (1u64 << Self::bit_index(x, y))) != 0
    }

    #[inline]
    pub fn clear(&mut self, x: u8, y: u8) {
        if x < 8 && y < 8 {
            self.bits &= !(1u64 << Self::bit_index(x, y));
        }
    }

    #[inline]
    pub fn set(&mut self, x: u8, y: u8) {
        if x < 8 && y < 8 {
            self.bits |= 1u64 << Self::bit_index(x, y);
        }
    }

    /// Carves a circle centered at `(cx, cy)` in Euclidean cell units.
    pub fn blast_circle(&mut self, cx: i32, cy: i32, r_cells: i32) -> (u64, u64) {
        let r = i128::from(r_cells);
        let r2 = r * r;
        let mut mask = 0u64;
        for y in 0..8i32 {
            for x in 0..8i32 {
                let dx = i128::from(x) - i128::from(cx);
                let dy = i128::from(y) - i128::from(cy);
                if dx * dx + dy * dy <= r2 {
                    mask |= 1u64 << ((y as u32) * 8 + (x as u32));
                }
            }
        }
        self.apply_damage_mask(mask)
    }
}

impl Bitboard64<Volumetric4x4x4> {
    #[inline]
    pub const fn bit_index_3d(x: u8, y: u8, z: u8) -> u32 {
        ((y as u32) << 4) | ((z as u32) << 2) | (x as u32)
    }

    #[inline]
    pub fn is_set_3d(self, x: u8, y: u8, z: u8) -> bool {
        if x >= 4 || y >= 4 || z >= 4 {
            return false;
        }
        (self.bits & (1u64 << Self::bit_index_3d(x, y, z))) != 0
    }

    pub fn set_3d(&mut self, x: u8, y: u8, z: u8) {
        if x < 4 && y < 4 && z < 4 {
            self.bits |= 1u64 << Self::bit_index_3d(x, y, z);
        }
    }

    #[inline]
    pub fn clear_3d(&mut self, x: u8, y: u8, z: u8) {
        if x < 4 && y < 4 && z < 4 {
            self.bits &= !(1u64 << Self::bit_index_3d(x, y, z));
        }
    }
}

/// GPU/Network-ready 16-byte packed destructible structure state.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct BuildingState16B {
    pub occupancy: u64,
    pub entity_id: u32,
    pub archetype_id: u16,
    /// bit 0: 0 = Planar8x8, 1 = Volumetric4x4x4; bit 1: collapsed/rubble
    pub layout_and_flags: u8,
    pub intact_count: u8,
}

impl BuildingState16B {
    pub const FLAG_VOLUMETRIC: u8 = 1 << 0;
    pub const FLAG_COLLAPSED: u8 = 1 << 1;

    pub fn new_planar(entity_id: u32, archetype_id: u16, occupancy: u64) -> Self {
        Self {
            occupancy,
            entity_id,
            archetype_id,
            layout_and_flags: if occupancy == 0 {
                Self::FLAG_COLLAPSED
            } else {
                0
            },
            intact_count: occupancy.count_ones() as u8,
        }
    }

    pub fn new_volumetric(entity_id: u32, archetype_id: u16, occupancy: u64) -> Self {
        let mut flags = Self::FLAG_VOLUMETRIC;
        if occupancy == 0 {
            flags |= Self::FLAG_COLLAPSED;
        }
        Self {
            occupancy,
            entity_id,
            archetype_id,
            layout_and_flags: flags,
            intact_count: occupancy.count_ones() as u8,
        }
    }

    #[inline]
    pub fn is_volumetric(&self) -> bool {
        (self.layout_and_flags & Self::FLAG_VOLUMETRIC) != 0
    }

    /// Applies damage mask and executes flood-fill structural shedding matching the layout.
    pub fn damage_and_collapse(&mut self, damage_mask: u64) -> (u32, u32) {
        let (hit, shed) = if self.is_volumetric() {
            let mut bb = Bitboard64::<Volumetric4x4x4>::from_bits(self.occupancy);
            let res = bb.apply_damage_mask(damage_mask);
            self.occupancy = bb.bits;
            res
        } else {
            let mut bb = Bitboard64::<Planar8x8>::from_bits(self.occupancy);
            let res = bb.apply_damage_mask(damage_mask);
            self.occupancy = bb.bits;
            res
        };
        self.intact_count = self.occupancy.count_ones() as u8;
        if self.intact_count == 0 {
            self.layout_and_flags |= Self::FLAG_COLLAPSED;
        }
        (hit.count_ones(), shed.count_ones())
    }

    pub const fn to_u32_words(&self) -> [u32; 2] {
        Bitboard64::<Planar8x8>::from_bits(self.occupancy).to_u32_words()
    }

    /// Lossless 16-bit words for flat `f32` snapshot streaming.
    #[inline]
    pub const fn to_u16_words(&self) -> [u16; 4] {
        [
            (self.occupancy & 0xFFFF) as u16,
            ((self.occupancy >> 16) & 0xFFFF) as u16,
            ((self.occupancy >> 32) & 0xFFFF) as u16,
            ((self.occupancy >> 48) & 0xFFFF) as u16,
        ]
    }
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<BuildingState16B>() == 16);
    assert!(offset_of!(BuildingState16B, occupancy) == 0);
    assert!(offset_of!(BuildingState16B, entity_id) == 8);
    assert!(offset_of!(BuildingState16B, archetype_id) == 12);
    assert!(offset_of!(BuildingState16B, layout_and_flags) == 14);
    assert!(offset_of!(BuildingState16B, intact_count) == 15);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planar_8x8_undercut_sheds_floating_upper_wall() {
        // Full 8x8 concrete facade
        let mut wall = Bitboard64::<Planar8x8>::full();
        // Cut entire row 1 (bits 8..16) -> rows 2..7 (48 blocks) lose ground support and collapse!
        let (hit, shed) = wall.apply_damage_mask(0x0000_0000_0000_FF00);
        assert_eq!(hit.count_ones(), 8);
        assert_eq!(shed.count_ones(), 48);
        // Only ground row 0 (8 blocks) remains standing
        assert_eq!(wall.bits, 0x0000_0000_0000_00FF);
    }

    #[test]
    fn planar_8x8_archway_stays_supported_via_single_pillar() {
        let mut wall = Bitboard64::<Planar8x8>::full();
        // Cut rows 1..2 on columns 1..7, leaving column 0 pillar intact
        let cut = 0x0000_0000_00FE_FE00u64;
        let (hit, shed) = wall.apply_damage_mask(cut);
        assert_eq!(hit.count_ones(), 14);
        assert_eq!(
            shed.count_ones(),
            0,
            "Upper lintel still anchored via col 0 pillar"
        );
        // Now sever column 0 at row 1 -> entire upper arch (rows 3..7 + remaining col 0 row 2) collapses!
        let (_, shed2) = wall.apply_damage_mask(1u64 << 8);
        assert!(shed2.count_ones() >= 40);
    }

    #[test]
    fn volumetric_4x4x4_collapse_sheds_upper_floors() {
        let mut bldg = BuildingState16B::new_volumetric(7, 1, u64::MAX);
        assert_eq!(core::mem::size_of::<BuildingState16B>(), 16);
        // Destroy entire 2nd floor (layer y=1 -> bits 16..32)
        let (hit, shed) = bldg.damage_and_collapse(0x0000_0000_FFFF_0000);
        assert_eq!(hit, 16);
        assert_eq!(shed, 32, "Floors y=2 and y=3 must collapse");
        assert_eq!(bldg.intact_count, 16);
        assert_eq!(bldg.occupancy, 0x0000_0000_0000_FFFF);
    }
}
