use strata_anim::{BlinkConfig, BlinkDriver, LookAtConfig, LookAtDriver};
use strata_core::{Pcg32, Vec2};

#[test]
fn blink_intervals_are_seeded_and_phases_are_smooth() {
    let config = BlinkConfig {
        min_interval_s: 0.5,
        max_interval_s: 1.0,
        close_s: 0.25,
        open_s: 0.5,
    };
    let seed = 14;
    let mut rng = Pcg32::from_seed(seed);
    let mut blink = BlinkDriver::new(seed, config);
    let first_interval = rng.range_f32(config.min_interval_s, config.max_interval_s);
    assert_eq!(blink.timer_s, first_interval);
    assert_eq!(blink.step(first_interval), 0.0);
    assert_eq!(blink.step(0.0625), 0.15625);
    assert_eq!(blink.step(0.1875), 1.0);
    assert_eq!(blink.step(0.125), 0.84375);

    let paused = blink.clone();
    for dt in [0.0, -0.125, f32::NAN, f32::INFINITY] {
        assert_eq!(blink.step(dt), paused.value);
        assert_eq!(blink, paused);
    }

    assert_eq!(blink.step(0.375), 0.0);
    assert_eq!(
        blink.timer_s,
        rng.range_f32(config.min_interval_s, config.max_interval_s)
    );
    assert_ne!(blink.rng_state(), paused.rng_state());
    assert_eq!(blink.rng_state(), rng.next_u64());
}

#[test]
fn blink_sequence_is_deterministic_and_bounded() {
    let config = BlinkConfig::default();
    let mut first = BlinkDriver::new(42, config);
    let mut second = BlinkDriver::new(42, config);
    let mut peak: f32 = 0.0;
    for _ in 0..2_400 {
        let a = first.step(1.0 / 120.0);
        let b = second.step(1.0 / 120.0);
        assert_eq!(a.to_bits(), b.to_bits());
        assert!((0.0..=1.0).contains(&a));
        peak = peak.max(a);
    }
    assert!(peak > 0.99);
    assert_eq!(first, second);
}

#[test]
fn blink_carries_time_across_phase_boundaries() {
    let mut blink = BlinkDriver::new(
        81,
        BlinkConfig {
            min_interval_s: 0.5,
            max_interval_s: 0.5,
            close_s: 0.25,
            open_s: 0.25,
        },
    );
    let mut split = blink.clone();
    assert_eq!(blink.step(1.875), 0.5);
    for _ in 0..15 {
        split.step(0.125);
    }
    assert_eq!(blink, split);
}

#[test]
fn look_at_converges_to_clamped_target_and_freezes_on_pause() {
    let config = LookAtConfig::default();
    let mut driver = LookAtDriver::new(config);
    let target = Vec2::new(10.0, -10.0);
    let mut previous = Vec2::ZERO;
    for _ in 0..240 {
        let angles = driver.step(target, 1.0 / 120.0);
        assert!((previous.x..=config.yaw_limit_rad).contains(&angles.x));
        assert!((-config.pitch_limit_rad..=previous.y).contains(&angles.y));
        previous = angles;
    }
    assert!((previous.x - config.yaw_limit_rad).abs() < 1.0e-5);
    assert!((previous.y + config.pitch_limit_rad).abs() < 1.0e-5);

    driver.step(Vec2::new(-10.0, 10.0), 0.1);
    assert_ne!(driver.velocity, Vec2::ZERO);
    let paused = driver.clone();
    for dt in [0.0, -0.125, f32::NAN, f32::INFINITY] {
        assert_eq!(driver.step(Vec2::ZERO, dt), paused.angles);
        assert_eq!(driver, paused);
    }
}

#[test]
fn look_at_matches_critical_damping_at_rest() {
    let config = LookAtConfig::default();
    let target = Vec2::new(0.25, -0.125);
    let mut driver = LookAtDriver::new(config);
    let mut split = driver.clone();
    let duration = 0.125;
    let angles = driver.step(target, duration);
    for _ in 0..4 {
        split.step(target, duration / 4.0);
    }

    let scaled_dt = config.omega * duration;
    let travel = 1.0 - (1.0 + scaled_dt) * (-scaled_dt).exp();
    assert!((angles - target.scale(travel)).len() < 1.0e-6);
    assert!((angles - split.angles).len() < 1.0e-6);
    assert!((driver.velocity - split.velocity).len() < 1.0e-6);
}
