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
        for (i, &(fo, lo)) in layout.offsets.iter().enumerate() {
            let p = foot_target(
                Vec3::new(x, 0.0, z) + fwd.scale(fo) + right.scale(lo),
                terrain,
                obstacles,
                spec,
            );
            self.feet[i] = p;
            self.start[i] = p;
            self.target[i] = p;
            self.swing_t[i] = 0.0;
            self.swinging[i] = false;
        }
        self.modes = [FootMode::Planted; N];
        self.pair_parity = 0;
        self.transfer_time = 0.0;
        self.initialized = true;
    }

    /// Set an externally driven leg pose, for example while airborne or when its
    /// support body moves. Grounded poses stay fixed until the next transfer.
    pub fn set_foot(&mut self, index: usize, mode: FootMode, position: Vec3) {
        self.feet[index] = position;
        self.start[index] = position;
        self.target[index] = position;
        self.modes[index] = mode;
        self.swinging[index] = mode == FootMode::Swinging;
        self.swing_t[index] = 0.0;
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
        if N == 0 || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        if !self.initialized {
            self.reset(x, z, yaw, terrain, obstacles, layout, spec);
            return;
        }

        let mut busy = false;
        for i in 0..N {
            if self.modes[i] != FootMode::Swinging {
                continue;
            }
            self.swing_t[i] += dt / 0.28;
            if self.swing_t[i] >= 1.0 {
                self.modes[i] = FootMode::Planted;
                self.swinging[i] = false;
                self.swing_t[i] = 0.0;
                self.feet[i] = self.target[i];
            } else {
                let t = self.swing_t[i];
                let mut point = self.start[i].lerp(self.target[i], smootherstep_f32(t));
                let lift = point.y + sin_f32(PI * t) * 0.72;
                let support = obstacles.sample_surface(
                    terrain,
                    point.x,
                    point.z,
                    spec.foot_radius_m,
                    spec.max_step_height_m,
                );
                point.y = lift.max(support.height_m);
                self.feet[i] = point;
                busy = true;
            }
        }
        if busy {
            return;
        }

        if crippled {
            for mode in &mut self.modes {
                if *mode == FootMode::PreSwingTransfer {
                    *mode = FootMode::Planted;
                }
            }
            self.transfer_time = 0.0;
            return;
        }

        if self.modes.contains(&FootMode::PreSwingTransfer) {
            self.transfer_time += dt;
            if self.transfer_time >= 0.045 {
                for i in 0..N {
                    if self.modes[i] == FootMode::PreSwingTransfer {
                        self.modes[i] = FootMode::Swinging;
                        self.swinging[i] = true;
                    }
                }
                self.pair_parity ^= 1;
            }
            return;
        }

        let (fwd, right) = sim_heading_basis(yaw);
        let spd = sqrt_f32(vx * vx + vz * vz);
        let lead = Vec3::new(vx, 0.0, vz).scale(0.24);
        let lead = lead.scale((spec.max_stride_reach_m.max(0.0) / lead.len().max(1e-5)).min(1.0));
        let threshold = if spd > 0.3 { 0.85 } else { 1.35 };
        let origin = Vec3::new(x, 0.0, z);
        let eligible = |phase| (0..N).filter(move |&i| u8::from(layout.second_group[i]) == phase);
        for phase in [self.pair_parity & 1, (self.pair_parity & 1) ^ 1] {
            let mut max_err = 0.0f32;
            for i in eligible(phase).filter(|&i| self.modes[i] == FootMode::Planted) {
                let (fo, lo) = layout.offsets[i];
                let target = foot_target(
                    origin + fwd.scale(fo) + right.scale(lo) + lead,
                    terrain,
                    obstacles,
                    spec,
                );
                let delta = target - self.feet[i];
                max_err = max_err.max(sqrt_f32(delta.x * delta.x + delta.z * delta.z));
                self.target[i] = target;
            }
            if max_err <= threshold {
                continue;
            }
            let has_support = eligible(phase ^ 1).any(|i| self.modes[i] == FootMode::Planted);
            // Keep the opposing group locked. With all supports in one group
            // (or one intact foot), lift one at a time.
            for i in eligible(phase) {
                if self.modes[i] == FootMode::Planted {
                    self.start[i] = self.feet[i];
                    self.modes[i] = FootMode::PreSwingTransfer;
                    if !has_support {
                        break;
                    }
                }
            }
            self.pair_parity = phase;
            self.transfer_time = 0.0;
            break;
        }
    }

    pub fn suspension_contacts(
        &self,
        origin: Vec3,
        yaw: f32,
        layout: &FootLayout<N>,
        leg_reach: f32,
    ) -> [SuspensionContact; N] {
        let (fwd, right) = sim_heading_basis(yaw);
        core::array::from_fn(|i| {
            let (forward, lateral) = layout.offsets[i];
            let hip = origin + fwd.scale(forward) + right.scale(lateral);
            let contact = self.feet[i] - Vec3::new(0.0, origin.y, 0.0);
            SuspensionContact::from_leg(
                forward,
                lateral,
                contact,
                hip,
                leg_reach,
                self.modes[i].support_load(),
            )
        })
    }
}

fn foot_target(
    point: Vec3,
    terrain: &TerrainField,
    obstacles: &ObstacleRegistry,
    spec: &LegRigSpec,
) -> Vec3 {
    let x = clamp_f32(point.x, terrain.x_min, terrain.x_max);
    let z = clamp_f32(point.z, terrain.z_min, terrain.z_max);
    let (x, z) = obstacles.project_outside_solids(x, z, spec.foot_radius_m, spec.max_step_height_m);
    let surface =
        obstacles.sample_surface(terrain, x, z, spec.foot_radius_m, spec.max_step_height_m);
    Vec3::new(x, surface.height_m, z)
}
