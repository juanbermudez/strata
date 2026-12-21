use std::{cell::RefCell, rc::Rc};

use strata_app::{
    platform::{sha256_product_id, AudioOutput, ProductId},
    SpatialAudioEngine,
};
use strata_core::AudioCueEvent;

#[cfg(any(feature = "native", feature = "web"))]
#[test]
fn desktop_callback_signatures_are_stable() {
    use std::time::Duration;
    use strata_app::{
        DesktopAppCallbacks, DesktopControls, HostInputEvent, VectorUiCompositor, Viewport,
    };
    use strata_render::{FramePacket, WgpuRenderer};

    fn check<T: DesktopAppCallbacks + ?Sized>() {
        let _: fn(&mut T, &mut WgpuRenderer, &mut SpatialAudioEngine, &mut VectorUiCompositor) =
            T::on_init;
        let _: fn(&mut T, &HostInputEvent) = T::on_input;
        let _: fn(&mut T, f32) = T::on_fixed_step;
        let _: fn(
            &mut T,
            f32,
            Viewport,
            &mut WgpuRenderer,
            &mut SpatialAudioEngine,
            &mut VectorUiCompositor,
        ) = T::on_render;
        let _: fn(&mut T, &mut DesktopControls) = T::on_controls;
        let _: fn(&mut T, &str, &HostInputEvent) = T::on_screen_input;
        let _: fn(&mut T, &mut SpatialAudioEngine) = T::on_audio;
        let _: fn(&mut T, Duration) = T::on_time_discarded;
        let _: for<'a> fn(&'a T) -> FramePacket<'a> = T::frame;
        let _: fn(&mut T, &mut WgpuRenderer) = T::on_renderer_reset;
    }
    check::<dyn DesktopAppCallbacks>();
}

#[test]
fn product_id_uses_the_full_sha256_digest() {
    assert_eq!(
        sha256_product_id(b"abc"),
        ProductId([
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ])
    );
}

#[cfg(feature = "native")]
#[test]
fn native_clock_tracks_visibility_and_monotonic_time() {
    use strata_app::platform::{native::NativeFrameClock, FrameClock};

    let mut clock = NativeFrameClock::new();
    assert!(clock.visible());
    let start = clock.now_us();
    clock.set_visible(false);
    assert!(!clock.visible());
    clock.set_visible(true);
    assert!(clock.visible());
    assert!(clock.now_us() >= start);
}

#[cfg(feature = "native")]
#[test]
fn null_output_accepts_complete_stereo_frames() {
    use strata_app::platform::native::NullAudioOutput;

    let mut output = NullAudioOutput::new(44_100);
    assert_eq!(output.sample_rate(), 44_100);
    assert_eq!(output.write(&[]), 0);
    assert_eq!(output.write(&[0.0; 5]), 2);
    assert_eq!(output.underruns(), 0);
}

#[test]
fn engine_writes_the_mixed_block_at_the_output_rate_across_short_writes() {
    struct Capture(Rc<RefCell<Vec<f32>>>);

    impl AudioOutput for Capture {
        fn sample_rate(&self) -> u32 {
            24_000
        }

        fn write(&mut self, samples: &[f32]) -> usize {
            let frames = (samples.len() / 2).min(7);
            self.0
                .borrow_mut()
                .extend_from_slice(&samples[..frames * 2]);
            frames
        }

        fn underruns(&self) -> u64 {
            0
        }
    }

    let captured = Rc::new(RefCell::new(Vec::new()));
    let mut engine = SpatialAudioEngine::with_output(Box::new(Capture(captured.clone())));
    let mut reference = SpatialAudioEngine::offline(24_000);
    for mixer in [&engine, &reference] {
        mixer.preload_pcm(1, 1, 24_000, vec![0.5; 64]).unwrap();
        mixer
            .play_cue(AudioCueEvent {
                cue: 1,
                gain: 1.0,
                ..Default::default()
            })
            .unwrap();
    }
    let block = engine.render_offline_stereo_block(128);
    assert!(block.iter().any(|&sample| sample != 0.0));
    assert_eq!(block, reference.render_offline_stereo_block(128));
    assert_eq!(block, *captured.borrow());
}

#[cfg(not(feature = "vector-ui-cpu"))]
#[test]
fn compositor_keeps_surface_extents_without_pixels() {
    use strata_app::{rasterize_svg, write_wgpu_rgba_bytes, SingleUiSurface, VectorUiCompositor};

    let mut ui = VectorUiCompositor::default();
    assert!(ui.overlay().is_none());
    ui.resize(320, 200).unwrap();
    ui.overlay_mut().unwrap().clear([255; 4]);
    let overlay = ui.overlay().unwrap();
    assert_eq!(overlay.dimensions(), (320, 200));
    assert!(overlay.pixels().is_empty());
    let mut upload = vec![255; 4];
    write_wgpu_rgba_bytes(overlay, &mut upload);
    assert!(upload.is_empty());
    ui.offscreen_mut("a", 20, 10).unwrap().clear([255; 4]);
    assert_eq!(ui.offscreen("a").unwrap().dimensions(), (20, 10));
    assert!(ui.remove_offscreen("a").unwrap().pixels().is_empty());
    assert!(ui.offscreen("a").is_none());
    assert!(rasterize_svg(b"<svg/>", 16, 16)
        .unwrap()
        .pixels()
        .is_empty());
}

#[cfg(feature = "web")]
#[test]
fn web_services_report_typed_errors() {
    use strata_app::platform::{web, PlatformError};

    assert!(matches!(
        web::frame_clock(),
        Err(PlatformError::Unavailable(_))
    ));
    assert!(matches!(
        web::input_source(),
        Err(PlatformError::Unavailable(_))
    ));
    assert!(matches!(
        web::audio_output(),
        Err(PlatformError::Unavailable(_))
    ));
    assert!(matches!(
        web::asset_store(),
        Err(PlatformError::Unimplemented(_))
    ));
    assert!(matches!(
        web::save_store(),
        Err(PlatformError::Unimplemented(_))
    ));
    assert!(matches!(
        web::session_transport(),
        Err(PlatformError::Unimplemented(_))
    ));
}
