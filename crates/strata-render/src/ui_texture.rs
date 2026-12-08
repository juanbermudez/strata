/// Convert rasterizer RGBA8 (sRGB channels premultiplied by alpha) for an
/// sRGB texture sampled with linear-light premultiplied-alpha blending.
/// Source and destination must have the same length in whole RGBA pixels.
pub fn encode_ui_rgba(source: &[u8], destination: &mut [u8]) {
    assert_eq!(source.len(), destination.len());
    assert_eq!(source.len() % 4, 0);
    use std::sync::OnceLock;
    static TABLE: OnceLock<Box<[u8; 65536]>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = Box::new([0; 65536]);
        for alpha in 1..=255 {
            for premul in 0..=alpha {
                let linear = srgb_to_linear(premul as f32 / alpha as f32) * alpha as f32 / 255.0;
                let encoded = if linear <= 0.003_130_8 {
                    12.92 * linear
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                table[alpha * 256 + premul] = (encoded * 255.0).round() as u8;
            }
        }
        table
    });
    for (pixel, out) in source.chunks_exact(4).zip(destination.chunks_exact_mut(4)) {
        let alpha = pixel[3];
        if alpha == 0 {
            out.copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if alpha == 255 {
            out.copy_from_slice(pixel);
            continue;
        }
        let row = usize::from(alpha) * 256;
        for i in 0..3 {
            out[i] = table[row + usize::from(pixel[i].min(alpha))];
        }
        out[3] = alpha;
    }
}

fn srgb_to_linear(srgb: f32) -> f32 {
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}
