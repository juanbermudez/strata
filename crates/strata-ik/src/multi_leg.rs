use super::*;
/// Ground offsets and alternating support groups in local body space.
pub struct FootLayout<const N: usize> {
    pub offsets: [(f32, f32); N],
    pub second_group: [bool; N],
}
impl<const N: usize> MultiLegGaitState<N> {
    #[allow(clippy::too_many_arguments)]
    pub fn reset(
        &mut self,
        x: f32,
        z: f32,
        yaw: f32,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
        layout: &FootLayout<N>,
        spec: &LegRigSpec,
    ) {
        let (fwd, right) = sim_heading_basis(yaw);
        for i in 0..N {
            let (fo, lo) = layout.offsets[i];
            let fx = x + fwd.x * fo + right.x * lo;
            let fz = z + fwd.z * fo + right.z * lo;
            let h = obstacles
                .sample_surface(terrain, fx, fz, spec.foot_radius_m, spec.max_step_height_m)
                .height_m;
            let p = Vec3::new(fx, h, fz);
            self.feet[i] = p;
            self.start[i] = p;
            self.target[i] = p;
            self.swing_t[i] = 0.0;
            self.swinging[i] = false;
        }
        self.pair_parity = 0;
        self.initialized = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        x: f32,
        z: f32,
        vx: f32,
        vz: f32,
        yaw: f32,
        crippled: bool,
        dt: f32,
        terrain: &TerrainField,
        obstacles: &ObstacleRegistry,
        layout: &FootLayout<N>,
        spec: &LegRigSpec,
    ) {
        if N == 0 {
            return;
        }
        if !self.initialized {
            self.reset(x, z, yaw, terrain, obstacles, layout, spec);
            return;
        }
        let d_check = abs_f32(self.feet[0].x - x) + abs_f32(self.feet[0].z - z);
        if d_check > 10.0 {
            self.reset(x, z, yaw, terrain, obstacles, layout, spec);
            return;
        }

        let (fwd, right) = sim_heading_basis(yaw);
        let spd = sqrt_f32(vx * vx + vz * vz);
        let mut any_swinging = false;

        for i in 0..N {
            if self.swinging[i] {
                any_swinging = true;
                self.swing_t[i] += dt / 0.28;
                if self.swing_t[i] >= 1.0 {
                    self.swinging[i] = false;
                    self.swing_t[i] = 0.0;
                    self.feet[i] = self.target[i];
                } else {
                    let t = clamp_f32(self.swing_t[i], 0.0, 1.0);
                    let h = smootherstep_f32(t);
                    self.feet[i].x = lerp_f32(self.start[i].x, self.target[i].x, h);
                    self.feet[i].z = lerp_f32(self.start[i].z, self.target[i].z, h);
                    self.feet[i].y =
                        lerp_f32(self.start[i].y, self.target[i].y, h) + sin_f32(PI * t) * 0.72;
                }
            } else {
                self.feet[i].y = obstacles
                    .sample_surface(
                        terrain,
                        self.feet[i].x,
                        self.feet[i].z,
                        spec.foot_radius_m,
                        spec.max_step_height_m,
                    )
                    .height_m;
            }
        }

        if !any_swinging && !crippled {
            let phase = self.pair_parity;
            let group = layout
                .second_group
                .iter()
                .enumerate()
                .filter(|(_, second)| u8::from(**second) == phase)
                .map(|(i, _)| i);
            let mut max_err = 0.0f32;
            let mut targets = [Vec3::ZERO; N];
            for fi in group.clone() {
                let (fo, lo) = layout.offsets[fi];
                let tx = clamp_f32(
                    x + fwd.x * fo + right.x * lo + vx * 0.24,
                    terrain.x_min + 1.0,
                    terrain.x_max - 1.0,
                );
                let tz = clamp_f32(
                    z + fwd.z * fo + right.z * lo + vz * 0.24,
                    terrain.z_min,
                    terrain.z_max,
                );
                let th = obstacles
                    .sample_surface(terrain, tx, tz, spec.foot_radius_m, spec.max_step_height_m)
                    .height_m;
                targets[fi] = Vec3::new(tx, th, tz);
                let err = sqrt_f32(
                    (tx - self.feet[fi].x) * (tx - self.feet[fi].x)
                        + (tz - self.feet[fi].z) * (tz - self.feet[fi].z),
                );
                max_err = max_f32(max_err, err);
            }
            let thresh = if spd > 0.3 { 0.85 } else { 1.35 };
            if max_err > thresh {
                for fi in group.clone() {
                    self.start[fi] = self.feet[fi];
                    self.target[fi] = targets[fi];
                    self.swing_t[fi] = 0.0;
                    self.swinging[fi] = true;
                }
                self.pair_parity ^= 1;
            }
        }
    }
}
