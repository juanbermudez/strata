use std::time::Duration;

use strata_app::*;
use strata_render::FramePacket;

#[test]
fn endpoint_guards() {
    let mut config = AppConfig::default();
    assert!(config.validate().is_ok());
    config.dev_port = FORBIDDEN_DEV_PORT;
    assert_eq!(config.validate_typed(), Err(AppConfigError::ForbiddenPort));
    config.dev_port = 0;
    for (address, key, expected) in [
        ("127.0.0.1:8743", "aB".repeat(32), Ok(())),
        ("[::1]:8743", "aB".repeat(32), Ok(())),
        (
            "0.0.0.0:8743",
            "ab".repeat(32),
            Err(AppConfigError::NonLoopback),
        ),
        (
            "[::]:8743",
            "ab".repeat(32),
            Err(AppConfigError::NonLoopback),
        ),
        (
            "127.0.0.1:8742",
            "ab".repeat(32),
            Err(AppConfigError::ForbiddenPort),
        ),
        (
            "127.0.0.1:8743",
            "xx".repeat(32),
            Err(AppConfigError::InvalidBearerToken),
        ),
        (
            "127.0.0.1:8743",
            "ab".repeat(31),
            Err(AppConfigError::InvalidBearerToken),
        ),
        (
            "127.0.0.1:8743",
            "a".repeat(65),
            Err(AppConfigError::InvalidBearerToken),
        ),
    ] {
        let mcp = NativeMcpConfig {
            bind: address.parse().unwrap(),
            bearer_token: key,
        };
        assert_eq!(mcp.validate(), expected);
        config.mcp = Some(mcp.into());
        assert_eq!(config.validate_typed(), expected);
    }
}

#[test]
fn double_tap_uses_inclusive_260ms_threshold_and_consumes_pairs() {
    let mut taps = DoubleTapDetector::default();
    let (left, right) = (Direction::Left, Direction::Right);
    let ms = Duration::from_millis;
    assert!(!taps.press(left, ms(10)));
    assert!(taps.press(left, ms(270)));
    assert!(!taps.press(left, ms(271)));
    assert!(!taps.press(left, ms(532)));
    assert!(!taps.press(right, ms(546)));
    assert!(!taps.press(left, ms(550)));
    taps.reset();
    assert!(!taps.press(left, ms(560)));

    let mut custom = DoubleTapDetector::new(ms(100));
    assert!(!custom.press(Direction::Up, ms(100)));
    assert!(!custom.press(Direction::Up, ms(99)));
    assert!(custom.press(Direction::Up, ms(199)));
}

#[test]
fn bindings_swap_conflicts_across_both_slots_and_persist_losslessly() {
    let mut inputs = InputBindingsManager::default();
    let action = "move\t左\n";
    for id in [action, "select", "unused"] {
        inputs.register(id);
    }
    let left = PhysicalBinding::Key(KeyCode::ArrowLeft);
    let letter = PhysicalBinding::Key(KeyCode::KeyA);
    let mouse = PhysicalBinding::Mouse(MouseButton::Other(65535));
    let (primary, secondary) = (BindingSlot::Primary, BindingSlot::Secondary);
    inputs.assign(action, primary, Some(left)).unwrap();
    inputs.assign(action, secondary, Some(letter)).unwrap();
    inputs.assign("select", secondary, Some(mouse)).unwrap();

    inputs.begin_capture(action, primary).unwrap();
    assert_eq!(
        inputs.capture(PhysicalBinding::Key(KeyCode::Escape)),
        Err(BindingError::ReservedEscape)
    );
    assert!(inputs.capture(mouse).unwrap());
    assert_eq!(inputs.bindings(action), Some([Some(mouse), Some(letter)]));
    assert_eq!(inputs.bindings("select"), Some([None, Some(left)]));
    assert_eq!(inputs.action_for(mouse), Some(action));
    inputs.assign(action, secondary, Some(mouse)).unwrap();
    assert_eq!(inputs.bindings(action), Some([Some(letter), Some(mouse)]));

    let snapshot = inputs.to_text();
    let decoded = InputBindingsManager::from_text(&snapshot).unwrap();
    assert_eq!(decoded.to_text(), snapshot);
    assert_eq!(decoded.bindings("unused"), Some([None, None]));
    assert!(matches!(
        InputBindingsManager::from_text("bindings-v1\n61\tkey:Escape\t-\n"),
        Err(BindingError::ReservedEscape)
    ));
}

#[test]
fn modal_stack_traps_focus_and_restores_it_after_escape() {
    let mut screens = ScreenManager::default();
    let mut bindings = InputBindingsManager::default();
    bindings.register("select");
    screens.register("view", ScreenPolicy::default()).unwrap();
    screens
        .register(
            "dialog",
            ScreenPolicy {
                modal: true,
                pauses_sim: true,
                show_cursor: true,
            },
        )
        .unwrap();
    screens
        .register(
            "options",
            ScreenPolicy {
                modal: true,
                show_cursor: true,
                ..Default::default()
            },
        )
        .unwrap();
    screens.set_focus_order("view", vec![1, 2]).unwrap();
    screens.set_focus_order("dialog", vec![10, 11, 12]).unwrap();
    screens.set_focus_order("options", vec![20, 21]).unwrap();
    screens.push("view").unwrap();
    assert!(screens.set_focus(2));
    assert!(!screens.traverse_focus(false));
    screens.push("dialog").unwrap();
    assert_eq!(screens.focus(), Some(10));
    assert!(screens.wants_cursor());
    assert!(screens.traverse_focus(true));
    assert_eq!(screens.focus(), Some(12));
    assert!(screens.traverse_focus(false));
    assert_eq!(screens.focus(), Some(10));
    assert!(!screens.set_focus(2));
    assert!(screens.set_focus(11));
    screens.push("options").unwrap();
    assert!(screens.is_paused());

    bindings
        .begin_capture("select", BindingSlot::Primary)
        .unwrap();
    assert_eq!(
        screens.escape(&mut bindings),
        EscapeAction::CancelledBinding
    );
    assert_eq!(screens.active_id(), Some("options"));
    assert_eq!(screens.escape(&mut bindings), EscapeAction::ClosedScreen);
    assert_eq!(screens.focus(), Some(11));
    assert_eq!(screens.escape(&mut bindings), EscapeAction::ClosedScreen);
    assert_eq!(screens.focus(), Some(2));
    assert!(!screens.is_paused());
    assert!(!screens.wants_cursor());
    assert_eq!(screens.escape(&mut bindings), EscapeAction::Unhandled);
}

#[test]
fn clock_caps_catch_up_preserves_fraction_and_resets_on_pause() {
    let ms = Duration::from_millis;
    let mut clock = FixedStepClock::new(ms(10));
    assert_eq!(
        clock.advance(ms(5)),
        FixedFrame {
            alpha: 0.5,
            ..Default::default()
        }
    );
    assert_eq!(
        clock.advance(ms(992)),
        FixedFrame {
            steps: MAX_CATCH_UP_STEPS,
            alpha: 0.7,
            discarded: ms(870),
        }
    );
    assert_eq!(
        clock.advance(ms(4)),
        FixedFrame {
            steps: 1,
            alpha: 0.1,
            ..Default::default()
        }
    );
    clock.set_paused(true);
    assert_eq!(clock.advance(ms(2500)), FixedFrame::default());
    clock.set_paused(false);
    assert_eq!(
        clock.advance(ms(9)),
        FixedFrame {
            alpha: 0.9,
            ..Default::default()
        }
    );
    assert_eq!(
        clock.advance(ms(1)),
        FixedFrame {
            steps: 1,
            ..Default::default()
        }
    );
    assert!((FixedStepClock::default().step_seconds() - 1.0 / 120.0).abs() < 1e-8);
}

#[test]
fn phase_one_headless_host_still_runs_explicit_ticks() {
    struct App(u32);
    impl HostApp for App {
        fn step(&mut self) {
            self.0 += 1;
        }
        fn frame(&self) -> FramePacket<'_> {
            FramePacket::triangles(&[], [0.0; 4])
        }
    }
    let mut host = HeadlessHostApp::new(&AppConfig::default(), App(0)).unwrap();
    host.run(12);
    host.run(7);
    assert_eq!(host.app.0, 19);
}
