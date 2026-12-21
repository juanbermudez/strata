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

fn attribute<'a, const N: usize>(
    a: gltf::Accessor<'_>,
    blob: &'a [u8],
) -> impl Iterator<Item = [f32; N]> + 'a {
    let view = a.view().expect("validated non-sparse accessor");
    let start = view.offset() + a.offset();
    let stride = view.stride().unwrap_or(a.size());
    let c = a.data_type();
    let normalized = a.normalized();
    (0..a.count()).map(move |i| {
        std::array::from_fn(|j| {
            bounded_gltf::component(c, normalized, &blob[start + i * stride + j * c.size()..])
        })
    })
}

pub fn load_glb_bytes(bytes: &[u8]) -> Result<ImportedScene, String> {
    let bounded_gltf::Validated {
        document: doc,
        bin,
        mut budget,
        ..
    } = bounded_gltf::parse(bytes).map_err(|e| e.to_string())?;
    let blob = bin.ok_or("missing binary chunk")?;
    if doc
        .extensions_required()
        .any(|ext| ext == "EXT_meshopt_compression")
    {
        return Err("unsupported required extension EXT_meshopt_compression".into());
    }
    for b in doc.buffers() {
        if !matches!(b.source(), gltf::buffer::Source::Bin) || b.length() > blob.len() {
            return Err("missing buffer data".into());
        }
    }
    if doc.accessors().any(|a| a.sparse().is_some()) {
        return Err("sparse accessors unsupported".into());
    }
    let mut instances = vec![usize::from(doc.nodes().len() == 0); doc.meshes().len()];
    for m in doc.nodes().filter_map(|n| n.mesh()) {
        instances[m.index()] += 1;
    }
    for m in doc.meshes() {
        for p in m.primitives() {
            let vertices = p
                .get(&gltf::Semantic::Positions)
                .ok_or("missing positions")?
                .count();
            let indices = p.indices().map_or(vertices, |a| a.count());
            let size = vertices * size_of::<Vertex44B>() + indices * size_of::<u32>();
            budget
                .charge(instances[m.index()], size)
                .map_err(|e| e.to_string())?;
        }
    }
    #[cfg(not(feature = "image-codecs"))]
    if doc.images().len() != 0 {
        return Err("GLB images require the image-codecs feature".into());
    }
    #[cfg(feature = "image-codecs")]
    let images = {
        let mut sources = Vec::new();
        for img in doc.images() {
            let gltf::image::Source::View { view, .. } = img.source() else {
                return Err("external image unsupported in binary asset".into());
            };
            let source = &blob[view.offset()..view.offset() + view.length()];
            let (w, h) = image::ImageReader::new(std::io::Cursor::new(source))
                .with_guessed_format()
                .map_err(|e| e.to_string())?
                .into_dimensions()
                .map_err(|e| e.to_string())?;
            let size = (w as usize)
                .checked_mul(h as usize)
                .and_then(|n| n.checked_mul(4))
                .filter(|n| *n <= bounded_gltf::VIEW_LIMIT)
                .ok_or("ASSET_DECODE_CAP")?;
            budget.charge(1, size).map_err(|e| e.to_string())?;
            sources.push(source);
        }
        sources
            .into_iter()
            .map(|source| {
                image::load_from_memory(source)
                    .map(|im| im.into_rgba8())
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<_, _>>()?
    };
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
            for pos in attribute::<3>(
                p.get(&gltf::Semantic::Positions)
                    .ok_or("missing positions")?,
                blob,
            ) {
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
            if let Some(normals) = p.get(&gltf::Semantic::Normals) {
                for (v, n) in mesh.vertices.iter_mut().zip(attribute::<3>(normals, blob)) {
                    v.normal = (normal_matrix * Vec3::from(n)).normalize_or(Vec3::Y).into();
                }
            } else {
                mesh.compute_face_weighted_normals();
            }
            let texture = p.material().pbr_metallic_roughness().base_color_texture();
            let transform = texture.as_ref().and_then(|t| t.texture_transform());
            let set = transform
                .as_ref()
                .and_then(|t| t.tex_coord())
                .or_else(|| texture.as_ref().map(|t| t.tex_coord()))
                .unwrap_or(0);
            if let Some(uv) = p.get(&gltf::Semantic::TexCoords(set)) {
                for (v, u) in mesh.vertices.iter_mut().zip(attribute::<2>(uv, blob)) {
                    v.uv = transform.as_ref().map_or(u, |t| {
                        let uv = Vec2::from(u) * Vec2::from(t.scale());
                        (Vec2::from(t.offset()) + Vec2::from_angle(-t.rotation()).rotate(uv)).into()
                    });
                }
            }
            if let Some(tangents) = p.get(&gltf::Semantic::Tangents) {
                for (v, t) in mesh.vertices.iter_mut().zip(attribute::<4>(tangents, blob)) {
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

/// Native preflight shared by the static loader and the asset importer.
/// Keep the BIN chunk borrowed until all declared sizes have been checked.
pub mod bounded_gltf {
    pub use gltf::json;
    use json::{
        accessor::{ComponentType as C, Type as T},
        animation::Property,
        mesh::Semantic,
        validation::{Checked::Valid, Validate},
        Root,
    };
    use strata_asset::meshopt::MeshoptFilter;

    pub const TOTAL_LIMIT: usize = 512 << 20;
    pub const VIEW_LIMIT: usize = 16 << 20;

    #[derive(Debug, PartialEq, Eq)]
    pub enum Error {
        Bounds,
        DecodeCap,
        JointLimit,
        Required(String),
        SparseOrder,
        Codec,
        Schema(String),
    }

    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(match self {
                Self::Bounds => "ASSET_GLTF_BOUNDS",
                Self::DecodeCap => "ASSET_DECODE_CAP",
                Self::JointLimit => "RIG_JOINT_LIMIT",
                Self::Required(name) => return write!(f, "ASSET_EXT_REQUIRED {name}"),
                Self::SparseOrder => "ASSET_SPARSE_ORDER",
                Self::Codec => "ASSET_CODEC",
                Self::Schema(message) => message,
            })
        }
    }
    impl std::error::Error for Error {}

    use Error::{Bounds, Codec, DecodeCap};

    pub struct Budget(usize);
    impl Budget {
        pub fn charge(&mut self, count: usize, width: usize) -> Result<(), Error> {
            self.0 = self
                .0
                .checked_sub(count.checked_mul(width).ok_or(DecodeCap)?)
                .ok_or(DecodeCap)?;
            Ok(())
        }
    }

    #[derive(serde::Deserialize, Clone, Copy, PartialEq, Eq)]
    #[serde(rename_all = "UPPERCASE")]
    pub enum Mode {
        Attributes,
        Triangles,
        Indices,
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct Compression {
        pub buffer: usize,
        #[serde(default)]
        pub byte_offset: usize,
        pub byte_length: usize,
        pub byte_stride: u32,
        pub count: u32,
        pub mode: Mode,
        #[serde(default, rename = "filter", deserialize_with = "filter")]
        filter_name: Option<MeshoptFilter>,
    }

    fn filter<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<MeshoptFilter>, D::Error> {
        use serde::Deserialize;
        match <&str>::deserialize(d)? {
            "NONE" => Ok(None),
            "OCTAHEDRAL" => Ok(Some(MeshoptFilter::Octahedral)),
            "QUATERNION" => Ok(Some(MeshoptFilter::Quaternion)),
            "EXPONENTIAL" => Ok(Some(MeshoptFilter::Exponential)),
            _ => Err(serde::de::Error::custom("invalid meshopt filter")),
        }
    }

    impl Compression {
        pub fn filter(&self) -> MeshoptFilter {
            self.filter_name.unwrap_or(MeshoptFilter::None)
        }

        fn check(&self, root: &Root, view: &json::buffer::View) -> Result<(), Error> {
            let stride = self.byte_stride;
            let size = u64::from(self.count) * u64::from(stride);
            let src = root.buffers.get(self.buffer).ok_or(Bounds)?;
            if self.byte_length == 0
                || self
                    .byte_offset
                    .checked_add(self.byte_length)
                    .ok_or(Bounds)? as u64
                    > src.byte_length.0
                || size != view.byte_length.0
                || view.byte_stride.is_some_and(|s| s.0 != stride as usize)
            {
                return Err(Bounds);
            }
            let valid = match self.mode {
                Mode::Attributes => {
                    (4..=256).contains(&stride)
                        && stride % 4 == 0
                        && match self.filter() {
                            MeshoptFilter::Octahedral => matches!(stride, 4 | 8),
                            MeshoptFilter::Quaternion => stride == 8,
                            _ => true,
                        }
                }
                Mode::Triangles | Mode::Indices => {
                    matches!(stride, 2 | 4)
                        && self.filter_name.is_none()
                        && (self.mode != Mode::Triangles || self.count % 3 == 0)
                }
            };
            if !valid {
                return Err(Codec);
            }
            Ok(())
        }
    }

    pub struct Validated<'a> {
        pub document: gltf::Document,
        pub bin: Option<&'a [u8]>,
        pub compression: Vec<Option<Compression>>,
        pub budget: Budget,
        /// Parent precedes child, including trees outside the default scene.
        pub order: Vec<(usize, Option<usize>)>,
    }

    fn chunks(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), Error> {
        if bytes.len() > TOTAL_LIMIT {
            return Err(DecodeCap);
        }
        if !bytes.starts_with(b"glTF") {
            return Ok((bytes, None));
        }
        let word = |at| {
            let data = bytes.get(at..at + 4).ok_or(Bounds)?;
            Ok::<_, Error>(u32::from_le_bytes(data.try_into().map_err(|_| Bounds)?) as usize)
        };
        if word(4)? != 2 || word(8)? != bytes.len() {
            return Err(Bounds);
        }
        let mut at = 12;
        let mut json = None;
        let mut bin = None;
        while at < bytes.len() {
            let size = word(at)?;
            let kind = word(at + 4)?;
            let start = at.checked_add(8).ok_or(Bounds)?;
            at = start.checked_add(size).ok_or(Bounds)?;
            let data = bytes.get(start..at).ok_or(Bounds)?;
            if size % 4 != 0 {
                return Err(Bounds);
            }
            match kind {
                0x4e4f534a if start == 20 => json = Some(data),
                0x004e4942 if json.is_some_and(|json: &[u8]| start == 28 + json.len()) => {
                    bin = Some(data)
                }
                0x4e4f534a | 0x004e4942 => return Err(Bounds),
                _ if json.is_some() => (),
                _ => return Err(Bounds),
            }
        }
        Ok((json.ok_or(Bounds)?, bin))
    }

    /// Guard attribute references before gltf-json indexes POSITION in its validation hook.
    pub fn parse(bytes: &[u8]) -> Result<Validated<'_>, Error> {
        let (source, bin) = chunks(bytes)?;
        if source.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(Bounds);
        }
        let document = gltf::Gltf::from_slice_without_validation(source)
            .map_err(|e| Error::Schema(e.to_string()))?
            .document;
        let root = document.as_json();
        for name in &root.extensions_required {
            if !matches!(
                name.as_str(),
                "KHR_mesh_quantization" | "KHR_texture_transform" | "EXT_meshopt_compression"
            ) {
                return Err(Error::Required(name.clone()));
            }
        }
        if root.skins.iter().any(|skin| skin.joints.len() > 256) {
            return Err(Error::JointLimit);
        }
        if root.asset.version != "2.0" {
            return Err(Bounds);
        }

        let mut budget = Budget(TOTAL_LIMIT);
        budget.charge(root.buffer_views.len(), size_of::<Option<Compression>>())?;
        let mut compression = Vec::with_capacity(root.buffer_views.len());
        for view in &root.buffer_views {
            let size = view.byte_length.0;
            if size > VIEW_LIMIT as u64 {
                return Err(DecodeCap);
            }
            budget.charge(size as usize, 1)?;
            let buffer = root.get(view.buffer).ok_or(Bounds)?;
            let end = view
                .byte_offset
                .unwrap_or_default()
                .0
                .checked_add(size)
                .ok_or(Bounds)?;
            if size == 0
                || end > buffer.byte_length.0
                || view.byte_stride.is_some_and(|s| s.0 % 4 != 0)
            {
                return Err(Bounds);
            }
            let ext = view
                .extensions
                .as_ref()
                .and_then(|e| e.others.get("EXT_meshopt_compression"));
            let plan = if let Some(value) = ext {
                let plan =
                    <Compression as serde::Deserialize>::deserialize(value).map_err(|_| Codec)?;
                plan.check(root, view)?;
                Some(plan)
            } else {
                None
            };
            compression.push(plan);
        }

        for p in root.meshes.iter().flat_map(|m| &m.primitives) {
            if p.attributes.values().any(|id| root.get(*id).is_none()) {
                return Err(Bounds);
            }
        }
        let mut errors = Vec::new();
        root.validate(root, json::Path::new, &mut |path, error| {
            if error != json::validation::Error::Unsupported && errors.len() < 32 {
                errors.push((path(), error));
            }
        });
        if !errors.is_empty() {
            return Err(Error::Schema(gltf::Error::Validation(errors).to_string()));
        }
        if root.images.iter().any(|img| match img.buffer_view {
            Some(_) => img.mime_type.is_none(),
            None => img.uri.is_none(),
        }) {
            return Err(Bounds);
        }
        for a in &root.accessors {
            check_accessor(root, a)?;
        }
        check_semantics(root)?;
        budget.charge(root.nodes.len(), size_of::<(usize, Option<usize>)>() + 1)?;
        let mut child = vec![false; root.nodes.len()];
        for node in &root.nodes {
            for id in node.children.iter().flatten() {
                if std::mem::replace(&mut child[id.value()], true) {
                    return Err(Bounds);
                }
            }
        }
        let mut order = Vec::with_capacity(child.len());
        for (i, has_parent) in child.iter().enumerate() {
            if !has_parent {
                order.push((i, None));
            }
        }
        let mut cursor = 0;
        while cursor < order.len() {
            let (parent, _) = order[cursor];
            order.extend(
                root.nodes[parent]
                    .children
                    .iter()
                    .flatten()
                    .map(|id| (id.value(), Some(parent))),
            );
            cursor += 1;
        }
        if order.len() != child.len() {
            return Err(Bounds);
        }
        Ok(Validated {
            document,
            bin,
            compression,
            budget,
            order,
        })
    }

    /// Includes the per-column padding of small integer matrices.
    pub fn element_size(a: &json::Accessor) -> usize {
        let width = a.component_type.unwrap().0.size();
        let t = a.type_.unwrap();
        match t {
            T::Mat2 => (2 * width).next_multiple_of(4) * 2,
            T::Mat3 => (3 * width).next_multiple_of(4) * 3,
            _ => width * t.multiplicity(),
        }
    }

    fn check_accessor(root: &Root, a: &json::Accessor) -> Result<(), Error> {
        let c = a.component_type.unwrap().0;
        let size = element_size(a) as u64;
        let count = a.count.0;
        if count == 0 || (a.normalized && matches!(c, C::F32 | C::U32)) {
            return Err(Bounds);
        }
        let offset = a.byte_offset.unwrap_or_default().0;
        let range = |id, start: u64, n: u64, size: u64, alignment: usize, sparse: bool| {
            let v: &json::buffer::View = root.get(id).ok_or(Bounds)?;
            let stride = v.byte_stride.map_or(size, |s| s.0 as u64);
            let last = (n - 1)
                .checked_mul(stride)
                .and_then(|s| s.checked_add(start))
                .and_then(|s| s.checked_add(size))
                .ok_or(Bounds)?;
            if stride < size
                || last > v.byte_length.0
                || (sparse && v.byte_stride.is_some())
                || start % alignment as u64 != 0
                || v.byte_offset.unwrap_or_default().0 % alignment as u64 != 0
            {
                return Err(Bounds);
            }
            Ok(())
        };
        if let Some(id) = a.buffer_view {
            range(id, offset, count, size, c.size(), false)?;
        } else if offset != 0 {
            return Err(Bounds);
        }
        if let Some(s) = &a.sparse {
            let n = s.count.0;
            if n == 0 || n > count {
                return Err(Bounds);
            }
            let width = s.indices.component_type.unwrap().0.size();
            range(
                s.indices.buffer_view,
                s.indices.byte_offset.0,
                n,
                width as u64,
                width,
                true,
            )?;
            range(
                s.values.buffer_view,
                s.values.byte_offset.0,
                n,
                size,
                c.size(),
                true,
            )?;
        }
        if count.checked_mul(size).ok_or(Bounds)? > VIEW_LIMIT as u64 {
            return Err(DecodeCap);
        }
        Ok(())
    }

    pub fn target_count(mesh: &json::Mesh) -> usize {
        mesh.primitives
            .first()
            .and_then(|p| p.targets.as_ref())
            .map_or(0, Vec::len)
    }

    fn check_semantics(root: &Root) -> Result<(), Error> {
        let quantized = root
            .extensions_used
            .iter()
            .chain(&root.extensions_required)
            .any(|e| e == "KHR_mesh_quantization");
        for mesh in &root.meshes {
            let targets = target_count(mesh);
            if targets > 65536 || mesh.weights.as_ref().is_some_and(|w| w.len() != targets) {
                return Err(Bounds);
            }
            for p in &mesh.primitives {
                let pos = p
                    .attributes
                    .get(&Valid(Semantic::Positions))
                    .ok_or(Bounds)?;
                let n = root.accessors[pos.value()].count;
                for (semantic, id) in &p.attributes {
                    let a = &root.accessors[id.value()];
                    let t = a.type_.unwrap();
                    let c = a.component_type.unwrap().0;
                    let float = c == C::F32;
                    let signed = matches!(c, C::I8 | C::I16);
                    let unsigned = matches!(c, C::U8 | C::U16);
                    let unit = float || unsigned && a.normalized;
                    let direction = float || quantized && signed && a.normalized;
                    let valid = match semantic.as_ref().unwrap() {
                        Semantic::Positions => {
                            t == T::Vec3 && (float || quantized && (signed || unsigned))
                        }
                        Semantic::Normals => t == T::Vec3 && direction,
                        Semantic::Tangents => t == T::Vec4 && direction,
                        Semantic::TexCoords(_) => {
                            t == T::Vec2 && (unit || quantized && (signed || unsigned))
                        }
                        Semantic::Colors(_) => matches!(t, T::Vec3 | T::Vec4) && unit,
                        Semantic::Joints(_) => t == T::Vec4 && unsigned && !a.normalized,
                        Semantic::Weights(_) => t == T::Vec4 && unit,
                        Semantic::Extras(_) => true,
                    };
                    if !valid || a.count != n {
                        return Err(Bounds);
                    }
                }
                if let Some(id) = p.indices {
                    let a = &root.accessors[id.value()];
                    if a.type_.unwrap() != T::Scalar
                        || a.normalized
                        || !matches!(a.component_type.unwrap().0, C::U8 | C::U16 | C::U32)
                    {
                        return Err(Bounds);
                    }
                }
                if p.targets.as_ref().map_or(0, Vec::len) != targets {
                    return Err(Bounds);
                }
                for target in p.targets.iter().flatten() {
                    for id in [target.positions, target.normals, target.tangents]
                        .into_iter()
                        .flatten()
                    {
                        let a = &root.accessors[id.value()];
                        let c = a.component_type.unwrap().0;
                        if a.count != n
                            || a.type_.unwrap() != T::Vec3
                            || !(c == C::F32
                                || quantized
                                    && matches!(c, C::I8 | C::I16)
                                    && (Some(id) == target.positions || a.normalized))
                        {
                            return Err(Bounds);
                        }
                    }
                }
            }
        }
        for skin in &root.skins {
            if let Some(id) = skin.inverse_bind_matrices {
                let a = &root.accessors[id.value()];
                if a.count.0 != skin.joints.len() as u64
                    || a.type_.unwrap() != T::Mat4
                    || a.component_type.unwrap().0 != C::F32
                {
                    return Err(Bounds);
                }
            }
        }
        for anim in &root.animations {
            for channel in &anim.channels {
                let node = root.get(channel.target.node).ok_or(Bounds)?;
                let Valid(path) = channel.target.path else {
                    return Err(Bounds);
                };
                let sampler = &anim.samplers[channel.sampler.value()];
                let times = &root.accessors[sampler.input.value()];
                let values = &root.accessors[sampler.output.value()];
                let cubic =
                    sampler.interpolation.unwrap() == json::animation::Interpolation::CubicSpline;
                let (ty, width) = match path {
                    Property::Translation | Property::Scale => (T::Vec3, 1),
                    Property::Rotation => (T::Vec4, 1),
                    Property::MorphTargetWeights => (
                        T::Scalar,
                        target_count(root.get(node.mesh.ok_or(Bounds)?).ok_or(Bounds)?),
                    ),
                };
                let count = times
                    .count
                    .0
                    .checked_mul(if cubic { 3 } else { 1 })
                    .and_then(|n| n.checked_mul(width as u64))
                    .ok_or(Bounds)?;
                if times.type_.unwrap() != T::Scalar
                    || times.component_type.unwrap().0 != C::F32
                    || values.type_.unwrap() != ty
                    || values.count.0 != count
                    || !(values.component_type.unwrap().0 == C::F32
                        || values.normalized
                            && matches!(path, Property::Rotation | Property::MorphTargetWeights))
                {
                    return Err(Bounds);
                }
            }
        }
        Ok(())
    }

    /// Convert a little-endian component using the accessor normalization rule.
    pub fn component(c: C, normalized: bool, b: &[u8]) -> f32 {
        let (value, divisor) = match c {
            C::I8 => (b[0] as i8 as f32, 127.),
            C::U8 => (b[0] as f32, 255.),
            C::I16 => (i16::from_le_bytes([b[0], b[1]]) as f32, 32767.),
            C::U16 => (u16::from_le_bytes([b[0], b[1]]) as f32, 65535.),
            C::U32 => return u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
            C::F32 => return f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        };
        if normalized {
            (value / divisor).max(-1.)
        } else {
            value
        }
    }
}
