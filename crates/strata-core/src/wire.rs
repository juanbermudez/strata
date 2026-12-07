#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct EntityDelta24B {
    pub entity_id: u32,
    pub pos_x_mm: i32,
    pub pos_z_mm: i16,
    pub pos_y_mm: i16,
    pub yaw_q16: u16,
    pub vel_q8: i16,
    pub state_bits: u32,
    pub value_a: u8,
    pub value_b: u8,
    pub flags: u8,
    pub classification: u8, // 1 B (bits0..5:kind, bits5..8:lane)
}

impl EntityDelta24B {
    pub fn to_bytes(self) -> [u8; 24] {
        let mut out = [0u8; 24];
        out[0..4].copy_from_slice(&self.entity_id.to_le_bytes());
        out[4..8].copy_from_slice(&self.pos_x_mm.to_le_bytes());
        out[8..10].copy_from_slice(&self.pos_z_mm.to_le_bytes());
        out[10..12].copy_from_slice(&self.pos_y_mm.to_le_bytes());
        out[12..14].copy_from_slice(&self.yaw_q16.to_le_bytes());
        out[14..16].copy_from_slice(&self.vel_q8.to_le_bytes());
        out[16..20].copy_from_slice(&self.state_bits.to_le_bytes());
        out[20] = self.value_a;
        out[21] = self.value_b;
        out[22] = self.flags;
        out[23] = self.classification;
        out
    }

    pub fn from_bytes(b: [u8; 24]) -> Self {
        Self {
            entity_id: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            pos_x_mm: i32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            pos_z_mm: i16::from_le_bytes([b[8], b[9]]),
            pos_y_mm: i16::from_le_bytes([b[10], b[11]]),
            yaw_q16: u16::from_le_bytes([b[12], b[13]]),
            vel_q8: i16::from_le_bytes([b[14], b[15]]),
            state_bits: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
            value_a: b[20],
            value_b: b[21],
            flags: b[22],
            classification: b[23],
        }
    }
}
