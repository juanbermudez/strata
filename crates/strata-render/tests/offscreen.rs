use strata_render::{geometry, FramePacket, RendererBackend, WgpuRenderer};
fn triangle_glb() -> Vec<u8> {
    let mut json=br#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-0.8,-0.8,0],"max":[0.8,0.8,0]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#.to_vec();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF".to_vec();
    for n in [2, 64 + json.len() as u32, json.len() as u32] {
        glb.extend(n.to_le_bytes())
    }
    glb.extend(b"JSON");
    glb.extend(json);
    glb.extend(36u32.to_le_bytes());
    glb.extend(b"BIN\0");
    for n in [-0.8f32, -0.8, 0., 0.8, -0.8, 0., 0., 0.8, 0.] {
        glb.extend(n.to_le_bytes())
    }
    glb
}
#[test]
fn offscreen_glb_triangle() {
    let points = geometry::positions(&triangle_glb()).unwrap();
    assert_eq!(points.len(), 3);
    let gpu = WgpuRenderer::open().unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(gpu.adapter.backend, wgpu::Backend::Metal);
    let (w, h) = (67, 47);
    let pixels = gpu
        .render(&FramePacket::triangles(&points, [0., 0., 0., 1.]), w, h)
        .unwrap();
    assert_eq!(pixels.len(), (w * h * 4) as usize);
    assert_eq!(&pixels[..4], &[0, 0, 0, 255]);
    let center = ((h / 2 * w + w / 2) * 4) as usize;
    assert!(pixels[center] > 180);
    let lit = pixels.chunks_exact(4).filter(|p| p[0] > 0).count();
    println!(
        "{:?} {}: {}x{}, {} colored pixels, {} packed bytes",
        gpu.adapter.backend,
        gpu.adapter.name,
        w,
        h,
        lit,
        pixels.len()
    );
}
