pub const MAX_THERMAL_NODES: usize = 16;
pub const MAX_THERMAL_EDGES: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThermalError {
    TooManyNodes,
    TooManyEdges,
    NonFiniteInput,
    InvalidCapacity,
    InvalidEdge,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThermalEdge12B {
    pub a: u8,
    pub b: u8,
    pub flags: u16,
    pub cond_w_per_k: f32,
    pub prox_w_per_k: f32,
}

#[derive(Clone, Debug)]
pub struct ThermalNetworkSpec {
    pub node_count: usize,
    pub heat_capacity_j_per_k: [f32; MAX_THERMAL_NODES],
    pub ambient_g_w_per_k: [f32; MAX_THERMAL_NODES],
    pub edges: [ThermalEdge12B; MAX_THERMAL_EDGES],
    pub edge_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ThermalTickInputs {
    pub dt_s: f32,
    pub ambient_c: f32,
    pub loop_c: f32,
    pub power_gen_w: [f32; MAX_THERMAL_NODES],
    pub cryo_power_w: [f32; MAX_THERMAL_NODES],
    pub coolant_g_w_per_k: [f32; MAX_THERMAL_NODES],
}

#[derive(Clone, Debug)]
pub struct ThermalState {
    pub temp_c: [f32; MAX_THERMAL_NODES],
}

impl Default for ThermalState {
    fn default() -> Self {
        Self {
            temp_c: [20.0; MAX_THERMAL_NODES],
        }
    }
}

pub fn conductive_conductance_w_per_k(
    contact_area_m2: f32,
    d_a_m: f32,
    k_a: f32,
    r_interface: f32,
    d_b_m: f32,
    k_b: f32,
) -> f32 {
    let denom = d_a_m / k_a + r_interface + d_b_m / k_b;
    if denom <= 0.0 || !denom.is_finite() {
        0.0
    } else {
        (contact_area_m2 / denom).max(0.0)
    }
}

pub fn proximity_conductance_w_per_k(
    shield_factor: f32,
    h_bay: f32,
    emissivity_eff: f32,
    t_mean_k: f32,
    facing_area_m2: f32,
    dist_m: f32,
    r0_m: f32,
) -> f32 {
    let _ = (shield_factor, h_bay, emissivity_eff, t_mean_k, facing_area_m2, dist_m, r0_m);
    0.0
}

pub fn total_thermal_energy_j(spec: &ThermalNetworkSpec, state: &ThermalState) -> f32 {
    let mut sum = 0.0f32;
    let n = spec.node_count.min(MAX_THERMAL_NODES);
    for i in 0..n {
        sum += spec.heat_capacity_j_per_k[i] * state.temp_c[i];
    }
    sum
}

pub fn step_thermal_network(
    _spec: &ThermalNetworkSpec,
    _state: &mut ThermalState,
    _inputs: &ThermalTickInputs,
) -> Result<(), ThermalError> {
    Ok(())
}
