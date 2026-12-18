pub const MAX_THERMAL_NODES: usize = 16;
pub const MAX_THERMAL_EDGES: usize = 32;

const STEFAN_BOLTZMANN: f32 = 5.6703744e-8;
const ABSOLUTE_ZERO_C: f32 = -273.15;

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
    if !contact_area_m2.is_finite()
        || !d_a_m.is_finite()
        || !k_a.is_finite()
        || !r_interface.is_finite()
        || !d_b_m.is_finite()
        || !k_b.is_finite()
        || contact_area_m2 <= 0.0
        || d_a_m < 0.0
        || d_b_m < 0.0
        || k_a <= 0.0
        || k_b <= 0.0
        || r_interface < 0.0
    {
        return 0.0;
    }
    let denom = d_a_m / k_a + r_interface + d_b_m / k_b;
    if denom <= 0.0 || !denom.is_finite() {
        0.0
    } else {
        let g = contact_area_m2 / denom;
        if g.is_finite() { g.max(0.0) } else { 0.0 }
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
    if !shield_factor.is_finite()
        || !h_bay.is_finite()
        || !emissivity_eff.is_finite()
        || !t_mean_k.is_finite()
        || !facing_area_m2.is_finite()
        || !dist_m.is_finite()
        || !r0_m.is_finite()
    {
        return 0.0;
    }
    let t = t_mean_k.max(0.0);
    let h_total =
        h_bay.max(0.0) + 4.0 * STEFAN_BOLTZMANN * emissivity_eff.clamp(0.0, 1.0) * (t * t * t);
    let q = dist_m.max(0.0) / r0_m.max(1e-4);
    let falloff = 1.0 / (1.0 + q * q);
    let result = shield_factor.clamp(0.0, 1.0) * h_total * facing_area_m2.max(0.0) * falloff;
    if result.is_finite() {
        result.max(0.0)
    } else {
        0.0
    }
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
    spec: &ThermalNetworkSpec,
    state: &mut ThermalState,
    inputs: &ThermalTickInputs,
) -> Result<(), ThermalError> {
    let n = spec.node_count;
    if n > MAX_THERMAL_NODES {
        return Err(ThermalError::TooManyNodes);
    }
    let m = spec.edge_count;
    if m > MAX_THERMAL_EDGES {
        return Err(ThermalError::TooManyEdges);
    }

    let dt = inputs.dt_s;
    let ambient_c = inputs.ambient_c;
    let loop_c = inputs.loop_c;
    if !dt.is_finite() || dt < 0.0 || !ambient_c.is_finite() || !loop_c.is_finite() {
        return Err(ThermalError::NonFiniteInput);
    }

    let mut inv_c = [0.0f32; MAX_THERMAL_NODES];
    let mut dt_over_c = [0.0f32; MAX_THERMAL_NODES];
    for i in 0..n {
        let cap = spec.heat_capacity_j_per_k[i];
        if !cap.is_finite() || cap <= 0.0 {
            return Err(ThermalError::InvalidCapacity);
        }
        let inv = 1.0 / cap;
        if !inv.is_finite() {
            return Err(ThermalError::InvalidCapacity);
        }
        let amb_g = spec.ambient_g_w_per_k[i];
        let cryo_w = inputs.cryo_power_w[i];
        let cool_g = inputs.coolant_g_w_per_k[i];
        if !state.temp_c[i].is_finite()
            || !amb_g.is_finite()
            || amb_g < 0.0
            || !inputs.power_gen_w[i].is_finite()
            || !cryo_w.is_finite()
            || cryo_w < 0.0
            || !cool_g.is_finite()
            || cool_g < 0.0
        {
            return Err(ThermalError::NonFiniteInput);
        }
        inv_c[i] = inv;
        dt_over_c[i] = dt * inv;
    }

    let mut sigma = [0.0f32; MAX_THERMAL_NODES];
    let mut edge_dt_g = [0.0f32; MAX_THERMAL_EDGES];
    for (&edge, dt_g_slot) in spec.edges[..m].iter().zip(edge_dt_g[..m].iter_mut()) {
        let a = edge.a as usize;
        let b = edge.b as usize;
        if a >= n || b >= n || a == b {
            return Err(ThermalError::InvalidEdge);
        }
        let cond = edge.cond_w_per_k;
        let prox = edge.prox_w_per_k;
        if !cond.is_finite() || !prox.is_finite() || cond < 0.0 || prox < 0.0 {
            return Err(ThermalError::InvalidEdge);
        }
        let g = cond + prox;
        if !g.is_finite() {
            return Err(ThermalError::InvalidEdge);
        }
        *dt_g_slot = dt * g;
        sigma[a] += dt_over_c[a] * g;
        sigma[b] += dt_over_c[b] * g;
    }

    if dt == 0.0 || n == 0 {
        return Ok(());
    }

    let mut flux_j = [0.0f32; MAX_THERMAL_NODES];
    for (&edge, &dt_g) in spec.edges[..m].iter().zip(edge_dt_g[..m].iter()) {
        let a = edge.a as usize;
        let b = edge.b as usize;
        let denom = 1.0 + sigma[a] + sigma[b];
        let dq = (dt_g / denom) * (state.temp_c[b] - state.temp_c[a]);
        flux_j[a] += dq;
        flux_j[b] -= dq;
    }

    let mut next_temp = [0.0f32; MAX_THERMAL_NODES];
    for i in 0..n {
        let dt_c = dt_over_c[i];
        let cool_g = inputs.coolant_g_w_per_k[i];
        let amb_g = spec.ambient_g_w_per_k[i];
        let cryo_w = inputs.cryo_power_w[i];
        let t_mid = state.temp_c[i] + flux_j[i] * inv_c[i];
        let source_w = inputs.power_gen_w[i] - cryo_w + cool_g * loop_c + amb_g * ambient_c;
        let denom = 1.0 + dt_c * (cool_g + amb_g);
        let t_next = (t_mid + dt_c * source_w) / denom;
        if !t_next.is_finite() {
            return Err(ThermalError::NonFiniteInput);
        }
        next_temp[i] = t_next.max(ABSOLUTE_ZERO_C);
    }

    state.temp_c[..n].copy_from_slice(&next_temp[..n]);
    Ok(())
}
