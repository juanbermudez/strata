/// Decode embedded triangle positions from a binary glTF mesh.
pub fn positions(bytes: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    let document = gltf::Gltf::from_slice(bytes).map_err(|e| e.to_string())?;
    let blob = document.blob.as_deref().ok_or("missing binary chunk")?;
    let primitive = document
        .meshes()
        .next()
        .and_then(|m| m.primitives().next())
        .ok_or("missing primitive")?;
    if primitive.mode() != gltf::mesh::Mode::Triangles {
        return Err("expected triangles".into());
    }
    let reader = primitive.reader(|buffer| match buffer.source() {
        gltf::buffer::Source::Bin => Some(blob),
        _ => None,
    });
    let points: Vec<_> = reader
        .read_positions()
        .ok_or("missing positions")?
        .collect();
    if let Some(indices) = reader.read_indices() {
        indices
            .into_u32()
            .map(|i| {
                points
                    .get(i as usize)
                    .copied()
                    .ok_or_else(|| "index outside position accessor".into())
            })
            .collect()
    } else {
        Ok(points)
    }
}

pub fn save_rgba(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> Result<(), String> {
    image::save_buffer(path, pixels, width, height, image::ColorType::Rgba8)
        .map_err(|e| e.to_string())
}
