use super::*;
use glam::{Mat3, Mat4, Vec4};
#[cfg(feature = "image-codecs")]
use image::RgbaImage;
pub struct ImportedPrimitive {
    pub mesh: MeshBuilder,
    pub material: Option<usize>,
}
pub struct ImportedMaterial {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emission: [f32; 3],
    /// Image indices in base color, normal, metal/rough, occlusion, emission order.
    pub maps: [Option<usize>; 5],
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub alpha_cutoff: f32,
}
pub struct ImportedScene {
    pub primitives: Vec<ImportedPrimitive>,
    pub materials: Vec<ImportedMaterial>,
    #[cfg(feature = "image-codecs")]
    pub images: Vec<RgbaImage>,
}

pub fn load_glb_bytes(bytes: &[u8]) -> Result<ImportedScene, String> {
    let doc = gltf::Gltf::from_slice(bytes).map_err(|e| e.to_string())?;
    if let Some(ext) = doc.extensions_required().next() {
        return Err(format!("unsupported required extension {ext}"));
    }
    let blob = doc.blob.as_deref().ok_or("missing binary chunk")?;
    for b in doc.buffers() {
        if !matches!(b.source(), gltf::buffer::Source::Bin) || b.length() > blob.len() {
            return Err("missing buffer data".into());
        }
    }
    for view in doc.views() {
        if view
            .offset()
            .checked_add(view.length())
            .is_none_or(|end| end > blob.len())
        {
            return Err("buffer view outside binary chunk".into());
        }
    }
    for a in doc.accessors() {
        if a.sparse().is_some() {
            return Err("sparse accessors unsupported".into());
        }
        let v = a.view().ok_or("missing accessor view")?;
        let stride = v.stride().unwrap_or(a.size());
        if a.count() == 0
            || stride < a.size()
            || a.count()
                .saturating_sub(1)
                .saturating_mul(stride)
                .saturating_add(a.offset())
                .saturating_add(a.size())
                > v.length()
        {
            return Err("accessor outside buffer view".into());
        }
    }
    #[cfg(not(feature = "image-codecs"))]
    if doc.images().len() != 0 {
        return Err("GLB images require the image-codecs feature".into());
    }
    #[cfg(feature = "image-codecs")]
    let mut images = Vec::new();
    #[cfg(feature = "image-codecs")]
    for img in doc.images() {
        let gltf::image::Source::View { view, .. } = img.source() else {
            return Err("external image unsupported in binary asset".into());
        };
        images.push(
            image::load_from_memory(&blob[view.offset()..view.offset() + view.length()])
                .map_err(|e| e.to_string())?
                .into_rgba8(),
        );
    }
    let materials = doc
        .materials()
        .map(|m| {
            let p = m.pbr_metallic_roughness();
            let n = m.normal_texture();
            let ao = m.occlusion_texture();
            ImportedMaterial {
                base_color: p.base_color_factor(),
                metallic: p.metallic_factor(),
                roughness: p.roughness_factor(),
                emission: m.emissive_factor(),
                normal_scale: n.as_ref().map_or(1., |x| x.scale()),
                occlusion_strength: ao.as_ref().map_or(1., |x| x.strength()),
                alpha_cutoff: match m.alpha_mode() {
                    gltf::material::AlphaMode::Mask => m.alpha_cutoff().unwrap_or(0.5),
                    gltf::material::AlphaMode::Blend => 0.35,
                    gltf::material::AlphaMode::Opaque => 0.0,
                },
                maps: [
                    p.base_color_texture().map(|x| x.texture().source().index()),
                    n.map(|x| x.texture().source().index()),
                    p.metallic_roughness_texture()
                        .map(|x| x.texture().source().index()),
                    ao.map(|x| x.texture().source().index()),
                    m.emissive_texture().map(|x| x.texture().source().index()),
                ],
            }
        })
        .collect();
    let mut primitives = Vec::new();
    let mut append_mesh = |mesh: gltf::Mesh, transform: Mat4| -> Result<(), String> {
        let linear = Mat3::from_mat4(transform);
        let det = linear.determinant();
        if !det.is_finite() || det.abs() < 1e-12 {
            return Err("singular mesh transform".into());
        }
        let normal_matrix = linear.inverse().transpose();
        for p in mesh.primitives() {
            if p.mode() != gltf::mesh::Mode::Triangles {
                return Err("expected triangles".into());
            }
            let reader = p.reader(|_| Some(blob));
            let mut mesh = MeshBuilder::default();
            for pos in reader.read_positions().ok_or("missing positions")? {
                mesh.vertices.push(Vertex44B::new(
                    transform.transform_point3(pos.into()),
                    Vec3::Y,
                    Vec2::ZERO,
                ));
            }
            mesh.indices = reader.read_indices().map_or_else(
                || (0..mesh.vertices.len() as u32).collect(),
                |i| i.into_u32().collect(),
            );
            mesh.validate()?;
            if det < 0. {
                for f in mesh.indices.chunks_exact_mut(3) {
                    f.swap(1, 2)
                }
            }
            if let Some(normals) = reader.read_normals() {
                for (v, n) in mesh.vertices.iter_mut().zip(normals) {
                    v.normal = (normal_matrix * Vec3::from(n)).normalize_or(Vec3::Y).into();
                }
            } else {
                mesh.compute_face_weighted_normals();
            }
            if let Some(uv) = reader.read_tex_coords(0) {
                for (v, u) in mesh.vertices.iter_mut().zip(uv.into_f32()) {
                    v.uv = u;
                }
            }
            if let Some(tangents) = reader.read_tangents() {
                for (v, t) in mesh.vertices.iter_mut().zip(tangents) {
                    let t = Vec4::from(t);
                    let a = linear * t.truncate();
                    let n = Vec3::from(v.normal);
                    v.set_tangent(
                        (a - n * a.dot(n)).normalize_or(n.any_orthonormal_vector()),
                        t.w * det.signum(),
                    );
                }
            } else {
                mesh.compute_tangents();
            }
            mesh.compute_cavity_ao();
            primitives.push(ImportedPrimitive {
                mesh,
                material: p.material().index(),
            });
        }
        Ok(())
    };
    if doc.nodes().len() == 0 {
        for m in doc.meshes() {
            append_mesh(m, Mat4::IDENTITY)?;
        }
    } else {
        let roots = if let Some(scene) = doc.default_scene().or_else(|| doc.scenes().next()) {
            scene.nodes().collect::<Vec<_>>()
        } else {
            let children: std::collections::HashSet<_> = doc
                .nodes()
                .flat_map(|n| n.children().map(|c| c.index()))
                .collect();
            doc.nodes()
                .filter(|n| !children.contains(&n.index()))
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        let mut stack = roots
            .into_iter()
            .rev()
            .map(|n| (n, Mat4::IDENTITY))
            .collect::<Vec<_>>();
        while let Some((node, parent)) = stack.pop() {
            if !seen.insert(node.index()) {
                return Err("invalid scene hierarchy".into());
            }
            let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
            if let Some(m) = node.mesh() {
                append_mesh(m, world)?;
            }
            stack.extend(
                node.children()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(|c| (c, world)),
            );
        }
    }
    if primitives.is_empty() {
        return Err("missing triangle primitives".into());
    }
    Ok(ImportedScene {
        primitives,
        materials,
        #[cfg(feature = "image-codecs")]
        images,
    })
}
