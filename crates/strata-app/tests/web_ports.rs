#![cfg(all(feature = "web", not(target_arch = "wasm32")))]

use std::time::Duration;
use strata_app::platform::{
    sha256_product_id,
    web::{
        clock::FrameState, tickets::Tickets, transport::Route, DeviceLoss, WebAssetStore,
        WebAudioOutput, WebFrameClock, WebInputSource, WebSaveStore, WebSessionTransport,
    },
    AssetStore, AssetTicket, AudioOutput, FrameClock, HostInputEvent, InputSource, PlatformError,
    SaveStore, SessionTransport,
};
use strata_render::organic::ViewTime;
use web_time::Instant;

#[test]
fn tickets_have_one_terminal_transition_and_one_consumer() {
    let tickets = Tickets::default();
    let callback = tickets.clone();
    let a = tickets.allocate();
    let b = tickets.allocate();
    assert_ne!(a, b);
    assert_eq!(tickets.poll(a), AssetTicket::Pending);
    assert_eq!(tickets.poll(a), AssetTicket::Pending);
    assert!(callback.complete(b, Err(PlatformError::QuotaExceeded)));
    assert!(!callback.complete(b, Ok(vec![1])));
    assert_eq!(
        tickets.poll(b),
        AssetTicket::Failed(PlatformError::QuotaExceeded)
    );
    assert!(callback.complete(a, Ok(vec![2])));
    assert_eq!(tickets.poll(a), AssetTicket::Ready(vec![2]));
    assert!(matches!(
        tickets.poll(a),
        AssetTicket::Failed(PlatformError::Unavailable(_))
    ));
    assert!(!callback.complete(a, Ok(vec![])));
}

#[test]
fn ticket_generation_rejects_late_completion() {
    let tickets = Tickets::default();
    let old = tickets.allocate();
    tickets.reset();
    let current = tickets.allocate();
    assert_eq!(tickets.generation(), 1);
    assert_ne!(old, current);
    assert!(!tickets.complete(old, Ok(vec![42])));
    assert_eq!(tickets.poll(current), AssetTicket::Pending);
    assert!(matches!(tickets.poll(old), AssetTicket::Failed(_)));
}

#[test]
fn suspension_excludes_hidden_time_and_resyncs_the_first_frame() {
    let origin = Instant::now();
    let at = |us| origin + Duration::from_micros(us);
    let clock = WebFrameClock::starting_at(origin);
    let active = |micros, delta_us| FrameState::Active {
        view_time: ViewTime { micros },
        delta_us,
    };
    assert_eq!(clock.frame_at(origin), active(0, 0));
    assert_eq!(clock.frame_at(at(20)), active(20, 20));
    clock.set_visible_at(false, at(30));
    clock.set_visible_at(false, at(80));
    assert!(!clock.visible());
    assert_eq!(clock.now_us(), 30);
    assert_eq!(clock.frame_at(at(999_999)), FrameState::Suspended);
    clock.set_visible_at(true, at(1_000_030));
    assert!(clock.visible());
    assert_eq!(clock.frame_at(at(1_000_040)), active(40, 0));
    clock.set_visible_at(true, at(1_000_041));
    assert_eq!(clock.frame_at(at(1_000_050)), active(50, 10));
}

#[test]
fn editor_owns_key_and_text_but_pointer_and_visibility_still_drain() {
    let mut source = WebInputSource::default();
    let key = HostInputEvent::Key {
        code: 65,
        pressed: true,
        repeat: false,
    };
    let text = HostInputEvent::Text { text: "字".into() };
    let pointer = HostInputEvent::PointerMove { x: 3.0, y: 2.0 };
    let hidden = HostInputEvent::VisibilityChanged { visible: false };
    source.push(key.clone());
    source.set_dom_proxy_text_focused(true);
    source.push(key.clone());
    source.push(text.clone());
    source.push(pointer.clone());
    source.push(hidden.clone());
    source.set_dom_proxy_text_focused(false);
    source.push(text.clone());
    let mut out = Vec::new();
    source.drain(&mut out);
    source.drain(&mut out);
    assert_eq!(out, [key, pointer, hidden, text]);
}

#[test]
fn gesture_and_low_water_bound_transferable_stereo_frames() {
    let mut audio = WebAudioOutput::new(44_100, 5);
    let samples = [0., 1., 2., 3., 4., 5., 6., 7., 8., 9., 10., 11.];
    assert_eq!(audio.sample_rate(), 44_100);
    assert_eq!(audio.write(&samples), 0);
    assert!(!audio.low_water());
    audio.unlock_on_gesture();
    assert!(audio.low_water());
    assert_eq!(audio.write(&samples[..5]), 2);
    assert_eq!(audio.write(&samples[4..]), 3);
    assert_eq!(audio.write(&samples), 0);
    assert_eq!(audio.take_block(), samples[..10]);
    assert_eq!(audio.writable_frames(), 0);
    assert_eq!(audio.consume(2), 2);
    assert!(!audio.low_water());
    assert_eq!(audio.consume(1), 1);
    assert!(audio.low_water());
    assert_eq!(audio.consume(128), 2);
    assert_eq!(audio.consume(128), 0);
    assert_eq!(audio.underruns(), 2);
}

#[test]
fn worklet_notices_use_absolute_counts_and_preserve_staged_samples() {
    let mut audio = WebAudioOutput::new(48_000, 4096);
    audio.unlock_on_gesture();
    audio.on_low_water(2048, 5);
    assert!(audio.low_water());
    assert_eq!(audio.write(&[1.0; 16]), 8);
    audio.on_low_water(2048, 5);
    assert_eq!(audio.buffered_frames(), 2056);
    assert_eq!(audio.underruns(), 5);
    assert_eq!(audio.take_block().len(), 16);
    audio.on_low_water(0, 4);
    assert_eq!(audio.writable_frames(), 4096);
    assert_eq!(audio.underruns(), 5);
}

#[test]
fn full_digest_required_before_either_cache_accepts_data() {
    let mut store = WebAssetStore::default();
    let bytes = b"asset".to_vec();
    let id = sha256_product_id(&bytes);
    let mut wrong = id;
    wrong.0[31] ^= 1;
    for quota in [100, 0] {
        store.set_quota(quota);
        let ticket = store.admit(wrong, bytes.clone());
        assert_eq!(
            store.poll(ticket),
            AssetTicket::Failed(PlatformError::DigestMismatch)
        );
        let miss = store.request(&wrong);
        assert!(matches!(store.poll(miss), AssetTicket::Failed(_)));
        assert!(!store.in_memory(&wrong));
    }
}

#[test]
fn eviction_and_exhausted_quota_keep_verified_bytes_available() {
    let mut store = WebAssetStore::default();
    for bytes in [vec![1, 2], vec![3, 4]] {
        let id = sha256_product_id(&bytes);
        let put = store.admit(id, bytes.clone());
        assert_eq!(store.poll(put), AssetTicket::Ready(bytes.clone()));
        assert_eq!(store.in_memory(&id), bytes[0] == 3);
        store.set_quota(0);
        assert!(store.in_memory(&id));
        let get = store.request(&id);
        assert_eq!(store.poll(get), AssetTicket::Ready(bytes));
    }
}

#[test]
fn indexed_transactions_publish_one_key_at_completion_and_abort_atomically() {
    let mut saves = WebSaveStore::default();
    let mut value = vec![1, 2];
    let first = saves.commit("a", &value);
    value[0] = 9;
    let second = saves.commit("b", &value);
    let abort = saves.commit("a", &[3]);
    let read_a = saves.load("a");
    let read_b = saves.load("b");
    assert_eq!(saves.poll(first), AssetTicket::Pending);
    for ticket in [first, second] {
        assert_eq!(saves.finish_next(Ok(())), Some(ticket));
        assert_eq!(saves.poll(ticket), AssetTicket::Ready(vec![]));
    }
    assert_eq!(
        saves.finish_next(Err(PlatformError::QuotaExceeded)),
        Some(abort)
    );
    assert_eq!(
        saves.poll(abort),
        AssetTicket::Failed(PlatformError::QuotaExceeded)
    );
    for (ticket, expected) in [(read_a, vec![1, 2]), (read_b, value)] {
        assert_eq!(saves.poll(ticket), AssetTicket::Pending);
        assert_eq!(saves.finish_next(Ok(())), Some(ticket));
        assert_eq!(saves.poll(ticket), AssetTicket::Ready(expected));
    }
    assert_eq!(saves.finish_next(Ok(())), None);
}

fn input(tick: u64, seq: u16) -> Vec<u8> {
    let mut packet = vec![0; 32];
    packet[..8].copy_from_slice(&[1, 1, 32, 0, 2, 0, 5, 0]);
    packet[8..16].copy_from_slice(&tick.to_le_bytes());
    packet[18] = 1;
    packet[20] = 1;
    packet[30..].copy_from_slice(&seq.to_le_bytes());
    packet
}

#[test]
fn three_ticks_survive_two_dropped_datagrams_and_overlaps_drain_once() {
    let mut transport = WebSessionTransport::new(9);
    for tick in 1..=4 {
        transport.send(9, &input(tick, 7));
        let packet = transport.next_outbound().unwrap();
        assert_eq!(packet.route, Route::WebTransport);
        assert_eq!(packet.bytes[18], tick.min(3) as u8);
        assert_eq!(packet.bytes[2] as usize, packet.bytes.len());
        if tick >= 3 {
            transport.receive_packet(9, packet.bytes.clone());
            transport.receive_packet(9, packet.bytes);
        }
    }
    transport.receive_packet(9, input(4, 8));
    let mut out = Vec::new();
    transport.poll(&mut out);
    transport.poll(&mut out);
    let mut expected: Vec<_> = (1..=4).map(|tick| (9, input(tick, 7))).collect();
    expected.push((9, input(4, 8)));
    assert_eq!(out, expected);
}

#[test]
fn failover_rejects_old_epochs_and_preserves_delivered_input_history() {
    let mut transport = WebSessionTransport::new(41);
    let mut out = Vec::new();
    transport.receive_packet(41, input(1, 1));
    transport.poll(&mut out);
    transport.send(41, &[7]);
    transport.receive_packet(41, vec![7]);
    transport.receive_packet(41, input(2, 2));
    assert_eq!(transport.failover(40), None);
    assert_eq!(transport.failover(41), Some(42));
    assert_eq!(transport.failover(42), None);
    assert_eq!(transport.route(), Route::WebSocket);
    transport.send(41, &[0]);
    assert!(transport.next_outbound().is_none());
    transport.send_reliable(42, &[0, 255]);
    let binary = transport.next_outbound().unwrap();
    assert_eq!(binary.route, Route::WebSocket);
    assert_eq!(binary.bytes, [0, 255]);
    assert!(binary.reliable);
    transport.receive_packet(41, input(2, 2));
    transport.receive_packet(42, input(1, 1));
    transport.receive_packet(42, input(2, 2));
    transport.poll(&mut out);
    assert_eq!(out, [(41, input(1, 1)), (42, input(2, 2))]);
}

#[test]
fn device_replacement_requires_a_current_loss_and_reselects_once() {
    let mut tracker = DeviceLoss::new(7);
    let mut selections = 0;
    assert!(!tracker.recovered(8, || selections += 1));
    assert!(!tracker.on_js_device_lost(6, "stale"));
    assert!(tracker.on_js_device_lost(7, "destroyed"));
    assert!(!tracker.on_js_device_lost(7, "duplicate"));
    assert_eq!(tracker.reason(), Some("destroyed"));
    assert!(!tracker.recovered(9, || selections += 1));
    assert!(tracker.recovered(8, || selections += 1));
    assert!(!tracker.recovered(8, || selections += 1));
    assert_eq!(tracker.reason(), None);
    assert!(!tracker.on_js_device_lost(7, "late"));
    assert!(tracker.on_js_device_lost(8, "unknown"));
    assert!(tracker.recovered(9, || selections += 1));
    assert_eq!(selections, 2);
    assert_eq!(tracker.generation(), 9);
}

#[test]
fn web_sources_avoid_incompatible_browser_apis() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for entry in std::fs::read_dir(root.join("src/platform/web")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            for banned in [
                concat!("Shared", "ArrayBuffer"),
                concat!("on_submitted_", "work_done"),
                concat!("set_device_", "lost_callback"),
                "std::sync::Mutex",
            ] {
                assert!(!source.contains(banned), "{} uses {banned}", path.display());
            }
        }
    }
}
