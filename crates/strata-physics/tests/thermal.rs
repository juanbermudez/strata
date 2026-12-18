use core::hint::black_box;
use core::mem::size_of;
use std::time::Instant;
use strata_physics::{
    MAX_THERMAL_EDGES, MAX_THERMAL_NODES, ThermalEdge12B, ThermalError, ThermalNetworkSpec,
    ThermalState, ThermalTickInputs, conductive_conductance_w_per_k,
    proximity_conductance_w_per_k, step_thermal_network, total_thermal_energy_j,
};

fn build_13_node_24_edge_spec() -> ThermalNetworkSpec {
    let mut heat_capacity_j_per_k = [0.0f32; MAX_THERMAL_NODES];
    let caps = [
        24_000.0, 2_800.0, 6_500.0, 9_200.0, 4_100.0, 5_400.0, 5_400.0, 3_600.0, 1_400.0, 850.0,
        7_800.0, 11_500.0, 3_200.0,
    ];
    heat_capacity_j_per_k[..13].copy_from_slice(&caps);

    let mut ambient_g_w_per_k = [0.0f32; MAX_THERMAL_NODES];
    let amb = [
        14.0, 4.0, 5.0, 12.0, 420.0, 28.0, 28.0, 6.0, 9.0, 7.0, 18.0, 34.0, 11.0,
    ];
    ambient_g_w_per_k[..13].copy_from_slice(&amb);

    let copper_g = conductive_conductance_w_per_k(0.08, 0.015, 385.0, 2.0e-5, 0.015, 385.0);
    let alu_g = conductive_conductance_w_per_k(0.06, 0.025, 167.0, 1.5e-4, 0.025, 167.0);
    let steel_g = conductive_conductance_w_per_k(0.10, 0.04, 45.0, 1.5e-4, 0.04, 45.0);
    let break_g = conductive_conductance_w_per_k(0.05, 0.02, 7.2, 2.5e-2, 0.02, 7.2);
    let prox_near = proximity_conductance_w_per_k(0.85, 12.0, 0.78, 560.0, 0.35, 0.25, 0.5);
    let prox_mid = proximity_conductance_w_per_k(0.40, 10.0, 0.65, 420.0, 0.25, 0.80, 0.5);

    let edge_defs: [(u8, u8, f32, f32); 24] = [
        (0, 1, copper_g, prox_near),
        (0, 2, steel_g, prox_near),
        (0, 3, alu_g, 0.0),
        (0, 7, break_g, prox_near),
        (0, 10, steel_g, prox_mid),
        (0, 12, break_g, prox_mid),
        (1, 2, copper_g, prox_mid),
        (1, 3, alu_g, 0.0),
        (1, 5, copper_g, 0.0),
        (1, 6, copper_g, 0.0),
        (1, 8, alu_g, prox_mid),
        (2, 8, break_g, prox_mid),
        (3, 4, copper_g, 0.0),
        (3, 5, alu_g, 0.0),
        (3, 6, alu_g, 0.0),
        (3, 8, alu_g, 0.0),
        (3, 10, alu_g, 0.0),
        (3, 11, alu_g, 0.0),
        (4, 10, steel_g, prox_mid),
        (5, 7, steel_g, prox_near),
        (6, 7, steel_g, prox_near),
        (8, 9, alu_g, prox_near),
        (9, 12, break_g, prox_mid),
        (10, 11, steel_g, 0.0),
    ];

    let mut edges = [ThermalEdge12B::default(); MAX_THERMAL_EDGES];
    for (idx, &(a, b, cond_w_per_k, prox_w_per_k)) in edge_defs.iter().enumerate() {
        edges[idx] = ThermalEdge12B {
            a,
            b,
            flags: 0,
            cond_w_per_k,
            prox_w_per_k,
        };
    }

    ThermalNetworkSpec {
        node_count: 13,
        heat_capacity_j_per_k,
        ambient_g_w_per_k,
        edges,
        edge_count: 24,
    }
}

#[test]
fn edge_struct_is_12_bytes() {
    assert_eq!(size_of::<ThermalEdge12B>(), 12);
}

#[test]
fn zero_source_energy_conservation_1000_steps() {
    let mut spec = build_13_node_24_edge_spec();
    spec.ambient_g_w_per_k = [0.0; MAX_THERMAL_NODES];

    let mut state = ThermalState::default();
    let initial_temps = [
        860.0, 130.0, 55.0, 92.0, 68.0, 520.0, 410.0, 115.0, 74.0, 46.0, 105.0, 88.0, 24.0,
    ];
    state.temp_c[..13].copy_from_slice(&initial_temps);

    let inputs = ThermalTickInputs {
        dt_s: 4.0 / 60.0,
        ambient_c: 20.0,
        loop_c: 40.0,
        power_gen_w: [0.0; MAX_THERMAL_NODES],
        cryo_power_w: [0.0; MAX_THERMAL_NODES],
        coolant_g_w_per_k: [0.0; MAX_THERMAL_NODES],
    };

    let e_init = total_thermal_energy_j(&spec, &state);
    let total_c: f32 = spec.heat_capacity_j_per_k[..13].iter().sum();
    let t_eq = e_init / total_c;

    let mut prev_min = initial_temps.iter().copied().fold(f32::INFINITY, f32::min);
    let mut prev_max = initial_temps
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);

    for step in 0..1000 {
        step_thermal_network(&spec, &mut state, &inputs).unwrap();
        let cur_min = state.temp_c[..13]
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        let cur_max = state.temp_c[..13]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            cur_min >= prev_min - 1e-4,
            "minimum temperature dropped at step {step}: {cur_min} < {prev_min}"
        );
        assert!(
            cur_max <= prev_max + 1e-4,
            "maximum temperature rose at step {step}: {cur_max} > {prev_max}"
        );
        prev_min = cur_min;
        prev_max = cur_max;
    }

    let e_final = total_thermal_energy_j(&spec, &state);
    let rel_err = (e_final - e_init).abs() / e_init.abs();
    assert!(
        rel_err <= 1e-4,
        "energy drift exceeded 1e-4: init={e_init} final={e_final} rel_err={rel_err}"
    );
    assert!(
        (state.temp_c[0] - t_eq).abs() < (initial_temps[0] - t_eq).abs(),
        "network did not progress toward equilibrium"
    );
}

#[test]
fn stiff_copper_edge_monotone_convergence_no_overshoot() {
    let g_copper = conductive_conductance_w_per_k(0.25, 0.005, 385.0, 2.0e-5, 0.005, 385.0);
    assert!(g_copper > 5_000.0);

    for &g_edge in &[g_copper, 1.0e6, 1.0e9] {
        let mut heat_capacity_j_per_k = [0.0f32; MAX_THERMAL_NODES];
        heat_capacity_j_per_k[0] = 400.0;
        heat_capacity_j_per_k[1] = 1_600.0;

        let mut edges = [ThermalEdge12B::default(); MAX_THERMAL_EDGES];
        edges[0] = ThermalEdge12B {
            a: 0,
            b: 1,
            flags: 0,
            cond_w_per_k: g_edge,
            prox_w_per_k: 0.0,
        };

        let spec = ThermalNetworkSpec {
            node_count: 2,
            heat_capacity_j_per_k,
            ambient_g_w_per_k: [0.0; MAX_THERMAL_NODES],
            edges,
            edge_count: 1,
        };

        let mut state = ThermalState::default();
        state.temp_c[0] = 900.0;
        state.temp_c[1] = 40.0;

        let t_eq = (400.0 * 900.0 + 1_600.0 * 40.0) / 2_000.0;
        let inputs = ThermalTickInputs {
            dt_s: 4.0 / 60.0,
            ambient_c: 20.0,
            loop_c: 30.0,
            power_gen_w: [0.0; MAX_THERMAL_NODES],
            cryo_power_w: [0.0; MAX_THERMAL_NODES],
            coolant_g_w_per_k: [0.0; MAX_THERMAL_NODES],
        };

        let mut prev_hot = state.temp_c[0];
        let mut prev_cold = state.temp_c[1];
        for step in 0..200 {
            step_thermal_network(&spec, &mut state, &inputs).unwrap();
            let hot = state.temp_c[0];
            let cold = state.temp_c[1];
            assert!(
                hot <= prev_hot + 1e-4,
                "hot node rose for g={g_edge} at step {step}: {hot} > {prev_hot}"
            );
            assert!(
                cold >= prev_cold - 1e-4,
                "cold node dropped for g={g_edge} at step {step}: {cold} < {prev_cold}"
            );
            assert!(
                hot >= cold - 1e-4,
                "temperatures inverted for g={g_edge} at step {step}: hot={hot} cold={cold}"
            );
            assert!(
                hot >= t_eq - 1e-3 && cold <= t_eq + 1e-3,
                "overshot equilibrium {t_eq} for g={g_edge} at step {step}: hot={hot} cold={cold}"
            );
            prev_hot = hot;
            prev_cold = cold;
        }

        assert!(
            (state.temp_c[0] - t_eq).abs() < 1e-2 && (state.temp_c[1] - t_eq).abs() < 1e-2,
            "stiff edge g={g_edge} failed to converge to {t_eq}: {:?}",
            &state.temp_c[..2]
        );
    }
}

#[test]
fn proximity_conductance_decay_shield_and_clamping() {
    let g_close = proximity_conductance_w_per_k(1.0, 15.0, 0.8, 600.0, 0.5, 0.0, 0.5);
    let g_mid = proximity_conductance_w_per_k(1.0, 15.0, 0.8, 600.0, 0.5, 0.5, 0.5);
    let g_double = proximity_conductance_w_per_k(1.0, 15.0, 0.8, 600.0, 0.5, 1.0, 0.5);
    let g_far = proximity_conductance_w_per_k(1.0, 15.0, 0.8, 600.0, 0.5, 2.5, 0.5);
    assert!(g_close > g_mid && g_mid > g_double && g_double > g_far && g_far > 0.0);
    assert!((g_mid / g_close - 0.5).abs() < 1e-6);
    assert!((g_double / g_close - 0.2).abs() < 1e-6);
    assert!((g_far / g_close - (1.0 / 26.0)).abs() < 1e-6);

    let g_half_shield = proximity_conductance_w_per_k(0.5, 15.0, 0.8, 600.0, 0.5, 0.5, 0.5);
    let g_zero_shield = proximity_conductance_w_per_k(0.0, 15.0, 0.8, 600.0, 0.5, 0.5, 0.5);
    let g_clamped_shield = proximity_conductance_w_per_k(2.5, 15.0, 0.8, 600.0, 0.5, 0.5, 0.5);
    assert!((g_half_shield - 0.5 * g_mid).abs() < 1e-6);
    assert_eq!(g_zero_shield, 0.0);
    assert!((g_clamped_shield - g_mid).abs() < 1e-6);

    let g_hot = proximity_conductance_w_per_k(1.0, 15.0, 0.8, 1000.0, 0.5, 0.5, 0.5);
    let g_cold = proximity_conductance_w_per_k(1.0, 15.0, 0.8, 300.0, 0.5, 0.5, 0.5);
    assert!(g_hot > g_cold);

    let g_conv_only = proximity_conductance_w_per_k(1.0, 20.0, 0.0, 600.0, 0.5, 0.0, 0.5);
    assert!((g_conv_only - 10.0).abs() < 1e-5);

    assert_eq!(
        proximity_conductance_w_per_k(f32::NAN, 15.0, 0.8, 600.0, 0.5, 0.5, 0.5),
        0.0
    );
    assert_eq!(
        proximity_conductance_w_per_k(1.0, 15.0, 0.8, f32::INFINITY, 0.5, 0.5, 0.5),
        0.0
    );
    assert_eq!(
        proximity_conductance_w_per_k(1.0, 15.0, 0.8, 1e20, 0.5, 0.5, 0.5),
        0.0
    );
    assert_eq!(
        conductive_conductance_w_per_k(f32::INFINITY, 0.01, 100.0, 0.0, 0.01, 100.0),
        0.0
    );
    assert_eq!(
        conductive_conductance_w_per_k(0.1, 0.01, -5.0, 0.0, 0.01, 100.0),
        0.0
    );
}

#[test]
fn coolant_and_cryo_sink_clamping() {
    let mut heat_capacity_j_per_k = [0.0f32; MAX_THERMAL_NODES];
    heat_capacity_j_per_k[0] = 500.0;
    heat_capacity_j_per_k[1] = 500.0;
    heat_capacity_j_per_k[2] = 500.0;

    let spec = ThermalNetworkSpec {
        node_count: 3,
        heat_capacity_j_per_k,
        ambient_g_w_per_k: [0.0; MAX_THERMAL_NODES],
        edges: [ThermalEdge12B::default(); MAX_THERMAL_EDGES],
        edge_count: 0,
    };

    let mut state = ThermalState::default();
    state.temp_c[0] = 600.0;
    state.temp_c[1] = 10.0;
    state.temp_c[2] = 150.0;

    let mut inputs = ThermalTickInputs {
        dt_s: 4.0 / 60.0,
        ambient_c: 20.0,
        loop_c: 45.0,
        power_gen_w: [0.0; MAX_THERMAL_NODES],
        cryo_power_w: [0.0; MAX_THERMAL_NODES],
        coolant_g_w_per_k: [0.0; MAX_THERMAL_NODES],
    };
    inputs.coolant_g_w_per_k[0] = 5.0e6;
    inputs.coolant_g_w_per_k[1] = 5.0e6;
    inputs.cryo_power_w[2] = 1.0e8;

    for _ in 0..20 {
        step_thermal_network(&spec, &mut state, &inputs).unwrap();
        assert!(state.temp_c[0] >= 45.0 - 1e-4 && state.temp_c[0] <= 600.0);
        assert!(state.temp_c[1] <= 45.0 + 1e-4 && state.temp_c[1] >= 10.0);
        assert!(state.temp_c[2] >= -273.15);
    }

    assert!((state.temp_c[0] - 45.0).abs() < 1e-2);
    assert!((state.temp_c[1] - 45.0).abs() < 1e-2);
    assert!((state.temp_c[2] - (-273.15)).abs() < 1e-4);

    let saved_temps = state.temp_c;

    let mut neg_amb_spec = spec.clone();
    neg_amb_spec.ambient_g_w_per_k[0] = -10.0;
    assert_eq!(
        step_thermal_network(&neg_amb_spec, &mut state, &inputs),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(state.temp_c, saved_temps);

    let mut neg_cool_inputs = inputs.clone();
    neg_cool_inputs.coolant_g_w_per_k[0] = -1000.0;
    assert_eq!(
        step_thermal_network(&spec, &mut state, &neg_cool_inputs),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(state.temp_c, saved_temps);

    let mut neg_cryo_inputs = inputs.clone();
    neg_cryo_inputs.cryo_power_w[0] = -5000.0;
    assert_eq!(
        step_thermal_network(&spec, &mut state, &neg_cryo_inputs),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(state.temp_c, saved_temps);
}

#[test]
fn error_validation_and_state_atomicity() {
    let base_spec = build_13_node_24_edge_spec();
    let base_state = ThermalState::default();
    let base_inputs = ThermalTickInputs {
        dt_s: 4.0 / 60.0,
        ambient_c: 25.0,
        loop_c: 40.0,
        power_gen_w: [0.0; MAX_THERMAL_NODES],
        cryo_power_w: [0.0; MAX_THERMAL_NODES],
        coolant_g_w_per_k: [0.0; MAX_THERMAL_NODES],
    };

    let mut s = base_spec.clone();
    s.node_count = MAX_THERMAL_NODES + 1;
    let mut st = base_state.clone();
    assert_eq!(
        step_thermal_network(&s, &mut st, &base_inputs),
        Err(ThermalError::TooManyNodes)
    );
    assert_eq!(st.temp_c, base_state.temp_c);

    let mut s = base_spec.clone();
    s.edge_count = MAX_THERMAL_EDGES + 1;
    assert_eq!(
        step_thermal_network(&s, &mut st, &base_inputs),
        Err(ThermalError::TooManyEdges)
    );

    for bad_cap in [0.0, -50.0, f32::NAN, f32::INFINITY] {
        let mut s = base_spec.clone();
        s.heat_capacity_j_per_k[4] = bad_cap;
        let mut st = base_state.clone();
        assert_eq!(
            step_thermal_network(&s, &mut st, &base_inputs),
            Err(ThermalError::InvalidCapacity)
        );
        assert_eq!(st.temp_c, base_state.temp_c);
    }

    let bad_edges = [
        ThermalEdge12B {
            a: 13,
            b: 0,
            flags: 0,
            cond_w_per_k: 10.0,
            prox_w_per_k: 0.0,
        },
        ThermalEdge12B {
            a: 0,
            b: 15,
            flags: 0,
            cond_w_per_k: 10.0,
            prox_w_per_k: 0.0,
        },
        ThermalEdge12B {
            a: 3,
            b: 3,
            flags: 0,
            cond_w_per_k: 10.0,
            prox_w_per_k: 0.0,
        },
        ThermalEdge12B {
            a: 0,
            b: 1,
            flags: 0,
            cond_w_per_k: -1.0,
            prox_w_per_k: 0.0,
        },
        ThermalEdge12B {
            a: 0,
            b: 1,
            flags: 0,
            cond_w_per_k: 0.0,
            prox_w_per_k: -0.5,
        },
        ThermalEdge12B {
            a: 0,
            b: 1,
            flags: 0,
            cond_w_per_k: f32::NAN,
            prox_w_per_k: 0.0,
        },
        ThermalEdge12B {
            a: 0,
            b: 1,
            flags: 0,
            cond_w_per_k: 0.0,
            prox_w_per_k: f32::INFINITY,
        },
    ];
    for bad_edge in bad_edges {
        let mut s = base_spec.clone();
        s.edges[5] = bad_edge;
        let mut st = base_state.clone();
        assert_eq!(
            step_thermal_network(&s, &mut st, &base_inputs),
            Err(ThermalError::InvalidEdge)
        );
        assert_eq!(st.temp_c, base_state.temp_c);
    }

    let mut inp = base_inputs.clone();
    inp.dt_s = -0.01;
    let mut st = base_state.clone();
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(st.temp_c, base_state.temp_c);

    let mut s = base_spec.clone();
    s.ambient_g_w_per_k[3] = -1.0;
    let mut st = base_state.clone();
    assert_eq!(
        step_thermal_network(&s, &mut st, &base_inputs),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(st.temp_c, base_state.temp_c);

    let mut inp = base_inputs.clone();
    inp.coolant_g_w_per_k[3] = -2.0;
    let mut st = base_state.clone();
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(st.temp_c, base_state.temp_c);

    let mut inp = base_inputs.clone();
    inp.cryo_power_w[3] = -3.0;
    let mut st = base_state.clone();
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );
    assert_eq!(st.temp_c, base_state.temp_c);

    let mut inp = base_inputs.clone();
    inp.dt_s = f32::NAN;
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );

    let mut inp = base_inputs.clone();
    inp.ambient_c = f32::INFINITY;
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );

    let mut inp = base_inputs.clone();
    inp.loop_c = f32::NEG_INFINITY;
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );

    let mut inp = base_inputs.clone();
    inp.power_gen_w[2] = f32::NAN;
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );

    let mut inp = base_inputs.clone();
    inp.cryo_power_w[2] = f32::INFINITY;
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );

    let mut inp = base_inputs.clone();
    inp.coolant_g_w_per_k[2] = f32::NAN;
    assert_eq!(
        step_thermal_network(&base_spec, &mut st, &inp),
        Err(ThermalError::NonFiniteInput)
    );

    let mut bad_state = base_state.clone();
    bad_state.temp_c[7] = f32::NAN;
    assert_eq!(
        step_thermal_network(&base_spec, &mut bad_state, &base_inputs),
        Err(ThermalError::NonFiniteInput)
    );

    let mut zero_dt = base_inputs.clone();
    zero_dt.dt_s = 0.0;
    zero_dt.power_gen_w[0] = 50_000.0;
    let mut st = base_state.clone();
    step_thermal_network(&base_spec, &mut st, &zero_dt).unwrap();
    assert_eq!(st.temp_c, base_state.temp_c);
}

#[test]
#[ignore]
fn bench_thermal_13_nodes_24_edges_under_200ns() {
    let spec = build_13_node_24_edge_spec();
    let mut inputs = ThermalTickInputs {
        dt_s: 4.0 / 60.0,
        ambient_c: 22.0,
        loop_c: 55.0,
        power_gen_w: [0.0; MAX_THERMAL_NODES],
        cryo_power_w: [0.0; MAX_THERMAL_NODES],
        coolant_g_w_per_k: [0.0; MAX_THERMAL_NODES],
    };
    inputs.power_gen_w[0] = 42_000.0;
    inputs.power_gen_w[1] = 3_800.0;
    inputs.power_gen_w[5] = 14_000.0;
    inputs.power_gen_w[6] = 9_500.0;
    inputs.power_gen_w[8] = 1_200.0;
    inputs.power_gen_w[11] = 6_400.0;
    inputs.coolant_g_w_per_k[0] = 320.0;
    inputs.coolant_g_w_per_k[1] = 95.0;
    inputs.coolant_g_w_per_k[5] = 140.0;
    inputs.coolant_g_w_per_k[6] = 140.0;
    inputs.coolant_g_w_per_k[8] = 75.0;

    let mut state = ThermalState::default();
    for _ in 0..10_000 {
        step_thermal_network(black_box(&spec), black_box(&mut state), black_box(&inputs)).unwrap();
    }

    const RUNS: usize = 5;
    const ITERS_PER_RUN: u64 = 1_000_000;
    let mut run_ns = [0.0f64; RUNS];
    let mut total_ns = 0.0f64;

    for slot in &mut run_ns {
        let start = Instant::now();
        for _ in 0..ITERS_PER_RUN {
            step_thermal_network(black_box(&spec), black_box(&mut state), black_box(&inputs))
                .unwrap();
        }
        let elapsed_ns = start.elapsed().as_nanos() as f64;
        total_ns += elapsed_ns;
        *slot = elapsed_ns / (ITERS_PER_RUN as f64);
    }

    black_box(&state);
    let total_iters = (RUNS as u64) * ITERS_PER_RUN;
    let mean_ns = total_ns / (total_iters as f64);
    let mut sorted = run_ns;
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median_ns = sorted[RUNS / 2];

    println!(
        "thermal_13n_24e: iters={total_iters} runs_ns={run_ns:.2?} mean_ns={mean_ns:.2} median_ns={median_ns:.2}"
    );
    assert!(
        median_ns < 200.0,
        "median ns/step exceeded 200 ns budget: {median_ns:.2} ns/step"
    );
}
