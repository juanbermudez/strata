use strata_app::*;
#[test]
fn svg_pixels() {
    let svg=br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="2" y="2" width="6" height="6" fill="red"/></svg>"#;
    let p = rasterize_svg(svg, 20, 20).unwrap();
    assert_eq!(p.pixel(0, 0).unwrap().alpha(), 0);
    assert_eq!(p.pixel(10, 10).unwrap().red(), 255);
}
#[test]
fn stereo_audio_mix() {
    let (sink, mix) = MixerSink::stereo(48000);
    let event = strata_core::AudioCueEvent {
        gain: 0.5,
        ..Default::default()
    };
    for level in [0.25, 0.5] {
        sink.play(
            &event,
            rodio::buffer::SamplesBuffer::new(2, 48000, vec![level; 8]),
        )
    }
    assert_eq!(mix.take(8).collect::<Vec<_>>(), vec![0.375; 8])
}
#[test]
fn endpoint_guards() {
    let mut c = AppConfig::default();
    assert!(c.validate().is_ok());
    c.dev_port = 8742;
    assert!(c.validate().is_err());
    c.dev_port = 0;
    for (address, key, valid) in [
        ("127.0.0.1:8743", "ab", true),
        ("[::1]:8743", "ab", true),
        ("0.0.0.0:8743", "ab", false),
        ("127.0.0.1:8742", "ab", false),
        ("127.0.0.1:8743", "xx", false),
    ] {
        c.mcp = Some((address.parse().unwrap(), key.repeat(32)));
        assert_eq!(c.validate().is_ok(), valid);
    }
}
