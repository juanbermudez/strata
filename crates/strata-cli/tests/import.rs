#[path = "../src/import/mod.rs"]
mod import;

use bytemuck::Zeroable;
use glam::{Mat4, Vec3};
use import::{
    import_bytes,
    streams::{reorder_streams, Delta, Grm1Anchor},
};
use serde_json::{json, Value};
use strata_anim::Interpolation;
use strata_asset::{
    abi::{LodRange48B, Vertex44B},
    deform_ref::{deform_lod, DeformInput, DeformMeshView},
};
use strata_render::geometry::{bounded_gltf::Error, load_glb_bytes};

fn glb(doc: &Value, bin: &[u8]) -> Vec<u8> {
    let mut text = serde_json::to_vec(doc).unwrap();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut bin = bin.to_vec();
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut bytes = b"glTF".to_vec();
    for n in [2, (28 + text.len() + bin.len()) as u32, text.len() as u32] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend(b"JSON");
    bytes.extend(text);
    bytes.extend((bin.len() as u32).to_le_bytes());
    bytes.extend(b"BIN\0");
    bytes.extend(bin);
    bytes
}

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

struct Fixture {
    doc: Value,
    bin: Vec<u8>,
}

impl Fixture {
    fn triangle() -> Self {
        let mut f = Self {
            doc: json!({"asset":{"version":"2.0"},"accessors":[],"bufferViews":[],
                "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0}]}),
            bin: Vec::new(),
        };
        f.add(
            &floats(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]),
            5126,
            "VEC3",
            3,
        );
        f.doc["accessors"][0]["min"] = json!([0, 0, 0]);
        f.doc["accessors"][0]["max"] = json!([1, 1, 0]);
        f
    }

    fn add(&mut self, bytes: &[u8], component: u32, ty: &str, count: usize) {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let views = self.doc["bufferViews"].as_array_mut().unwrap();
        let index = views.len();
        views.push(json!({"buffer":0,"byteOffset":self.bin.len(),"byteLength":bytes.len()}));
        self.bin.extend_from_slice(bytes);
        self.doc["accessors"].as_array_mut().unwrap().push(json!({
            "bufferView":index,"componentType":component,"type":ty,"count":count
        }));
        self.doc["buffers"] = json!([{"byteLength":self.bin.len()}]);
    }

    fn bytes(&self) -> Vec<u8> {
        glb(&self.doc, &self.bin)
    }
}

fn reject(doc: Value, expected: Error) {
    let bytes = glb(&doc, &[]);
    assert_eq!(import_bytes(&bytes, None).unwrap_err(), expected);
    assert_eq!(load_glb_bytes(&bytes).err().unwrap(), expected.to_string());
}

#[test]
fn bounded_headers_and_references() {
    let mut bytes = Fixture::triangle().bytes();
    bytes.pop();
    assert_eq!(import_bytes(&bytes, None).unwrap_err(), Error::Bounds);
    let mut bytes = Fixture::triangle().bytes();
    bytes[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(import_bytes(&bytes, None).unwrap_err(), Error::Bounds);
    reject(
        json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":32}],
        "bufferViews":[{"buffer":0,"byteOffset":u64::MAX,"byteLength":16}]}),
        Error::Bounds,
    );
    reject(
        json!({"asset":{"version":"2.0"},"nodes":[{},{"children":[2]},{"children":[1]}]}),
        Error::Bounds,
    );
    reject(
        json!({"asset":{"version":"2.0"},"skins":[{"joints":vec![0;257]}]}),
        Error::JointLimit,
    );
    for name in ["KHR_meshopt_compression", "VENDOR_unknown"] {
        reject(
            json!({"asset":{"version":"2.0"},"extensionsRequired":[name]}),
            Error::Required(name.into()),
        );
    }
    assert!(import::run(&[]).is_err());
}

#[test]
fn decode_caps_precede_codec_and_buffer_reads() {
    for (n, len) in [(1, 16 * 1024 * 1024 + 1), (33, 16 * 1024 * 1024)] {
        let views = vec![json!({"buffer":0,"byteLength":len}); n];
        reject(
            json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":len}],"bufferViews":views}),
            Error::DecodeCap,
        );
    }
}

#[test]
fn malformed_accessor_cannot_reach_reader() {
    for (key, value) in [
        ("byteOffset", json!(u64::MAX)),
        ("count", json!(u64::MAX)),
        ("type", json!("VEC2")),
        ("componentType", json!(5125)),
    ] {
        let mut f = Fixture::triangle();
        f.doc["accessors"][0][key] = value;
        assert_eq!(import_bytes(&f.bytes(), None).unwrap_err(), Error::Bounds);
        assert!(load_glb_bytes(&f.bytes()).is_err());
    }
    let mut f = Fixture::triangle();
    f.doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(99);
    assert_eq!(import_bytes(&f.bytes(), None).unwrap_err(), Error::Bounds);
}

fn compressed(indices: [u8; 2]) -> Vec<u8> {
    let mut bin = vec![0xa0];
    bin.resize(1 + 12 + 32, 0);
    bin[33..].copy_from_slice(&floats(&[1., 2., 3.]));
    bin.extend(indices);
    bin.push(0);
    bin.extend(floats(&[4., 5., 6., 7., 8., 9.]));
    let doc = json!({"asset":{"version":"2.0"},"extensionsRequired":["EXT_meshopt_compression"],
        "buffers":[{"byteLength":bin.len()},{"byteLength":36}],
        "bufferViews":[{"buffer":1,"byteLength":36,"byteStride":12,"extensions":{
            "EXT_meshopt_compression":{"buffer":0,"byteLength":45,"byteStride":12,"count":3,"mode":"ATTRIBUTES","filter":"NONE"}}},
            {"buffer":0,"byteOffset":45,"byteLength":2},{"buffer":0,"byteOffset":48,"byteLength":24}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[1,2,3],"max":[7,8,9],
            "sparse":{"count":2,"indices":{"bufferView":1,"componentType":5121},"values":{"bufferView":2}}}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]});
    glb(&doc, &bin)
}

#[test]
fn meshopt_then_sparse() {
    let scene = import_bytes(&compressed([0, 2]), None).unwrap();
    let v = &scene.meshes[0][0].vertices;
    assert_eq!(
        [v[0].position, v[1].position, v[2].position],
        [[4., 5., 6.], [1., 2., 3.], [7., 8., 9.]]
    );
    for pair in [[1, 1], [2, 1]] {
        assert_eq!(
            import_bytes(&compressed(pair), None).unwrap_err(),
            Error::SparseOrder
        );
    }
    let mut bytes = compressed([1, 1]);
    let start = bytes.len() - 72;
    bytes[start] = 0xa1;
    assert_eq!(import_bytes(&bytes, None).unwrap_err(), Error::Codec);
}

#[test]
fn quantized_and_transformed_uv_sets() {
    let mut f = Fixture::triangle();
    f.bin[..9].copy_from_slice(&[255, 0, 4, 1, 2, 3, 4, 5, 6]);
    f.doc["accessors"][0]["componentType"] = json!(5120);
    f.add(&[0; 6], 5121, "VEC2", 3);
    f.add(&[255, 128, 0, 255, 0, 0], 5121, "VEC2", 3);
    f.doc["accessors"][2]["normalized"] = json!(true);
    f.doc["extensionsRequired"] = json!(["KHR_mesh_quantization", "KHR_texture_transform"]);
    f.doc["images"] = json!([{"uri":"image.png"}]);
    f.doc["textures"] = json!([{"source":0}]);
    f.doc["materials"] = json!([{"pbrMetallicRoughness":{"baseColorTexture":{"index":0,"extensions":{
        "KHR_texture_transform":{"texCoord":1,"scale":[2,3],"rotation":std::f32::consts::FRAC_PI_2,"offset":[4,5]}
    }}}}]);
    f.doc["meshes"][0]["primitives"][0] =
        json!({"attributes":{"POSITION":0,"TEXCOORD_0":1,"TEXCOORD_1":2},"material":0});
    let scene = import_bytes(&f.bytes(), None).unwrap();
    let v = scene.meshes[0][0].vertices[0];
    assert_eq!(v.position, [-1., 0., 4.]);
    assert_eq!(v.uv, [0., 0.]);
    let [u, v] = v.texture_uvs[0].unwrap();
    assert!((u - (4. + 3. * 128. / 255.)).abs() < 1e-6 && (v - 3.).abs() < 1e-6);
}

#[test]
fn animation_preserves_keys_and_deinterleaves_morph_triplets() {
    let mut f = Fixture::triangle();
    f.add(&floats(&[0., 2.]), 5126, "SCALAR", 2);
    f.add(&floats(&[1., 2., 3., 4., 5., 6.]), 5126, "VEC3", 2);
    let cubic: Vec<f32> = (0..18).map(|n| n as f32 - 5.).collect();
    f.add(&floats(&cubic), 5126, "VEC3", 6);
    let weights: Vec<f32> = (0..12).map(|n| n as f32).collect();
    f.add(&floats(&weights), 5126, "SCALAR", 12);
    f.doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":0},{"POSITION":0}]);
    f.doc["nodes"][0]["children"] = json!([1]);
    f.doc["nodes"].as_array_mut().unwrap().push(json!({}));
    f.doc["animations"] = json!([{"samplers":[
        {"input":1,"output":2,"interpolation":"STEP"},
        {"input":1,"output":2,"interpolation":"LINEAR"},
        {"input":1,"output":3,"interpolation":"CUBICSPLINE"},
        {"input":1,"output":4,"interpolation":"CUBICSPLINE"}],
        "channels":[{"sampler":0,"target":{"node":0,"path":"translation"}},
            {"sampler":1,"target":{"node":0,"path":"scale"}},
            {"sampler":2,"target":{"node":1,"path":"translation"}},
            {"sampler":3,"target":{"node":0,"path":"weights"}}]}]);
    let asset = import_bytes(&f.bytes(), None).unwrap();
    let clip = &asset.animations[0];
    let channels = &clip.channels;
    assert_eq!(channels[0].interp, Interpolation::Step);
    assert_eq!(channels[1].interp, Interpolation::Linear);
    assert_eq!(channels[0].values, [1., 2., 3., 4., 5., 6.]);
    assert_eq!(channels[1].values, channels[0].values);
    assert_eq!(channels[2].interp, Interpolation::CubicSpline);
    assert_eq!(channels[2].values, cubic);
    let tracks = &clip.morph_tracks;
    assert_eq!(tracks[0].track.values, [0., 2., 4., 6., 8., 10.]);
    assert_eq!(tracks[1].track.values, [1., 3., 5., 7., 9., 11.]);
    assert_eq!(tracks[1].track.interp, Interpolation::CubicSpline);
    assert_eq!(tracks[1].track.times, [0., 2.]);
    assert_eq!(tracks[1].track.target, 1);
    f.doc["animations"][0]["samplers"][2]["output"] = json!(2);
    assert_eq!(import_bytes(&f.bytes(), None).unwrap_err(), Error::Bounds);
}

fn rig() -> Fixture {
    let mut f = Fixture::triangle();
    f.add(&[0; 12], 5121, "VEC4", 3);
    f.add(&[255, 0, 0, 0].repeat(3), 5121, "VEC4", 3);
    f.doc["accessors"][2]["normalized"] = json!(true);
    let bind = Mat4::from_translation(Vec3::new(-1., -2., 0.));
    f.add(&floats(&bind.to_cols_array()), 5126, "MAT4", 1);
    f.doc["meshes"][0]["primitives"][0]["attributes"] =
        json!({"POSITION":0,"WEIGHTS_0":2,"JOINTS_0":1});
    f.doc["nodes"] = json!([
        {"translation":[10,4,-1],"rotation":[0,0,0.70710677,0.70710677],"children":[1,2]},
        {"translation":[6,8,0],"mesh":0,"skin":0},
        {"translation":[3,2,0]}]);
    f.doc["skins"] = json!([{"joints":[2],"inverseBindMatrices":3}]);
    f
}

#[test]
fn non_identity_parent_placement_applied_once() {
    let asset = import_bytes(&rig().bytes(), None).unwrap();
    let mesh = &asset.meshes[0][0];
    let mut influences = Vec::new();
    let vertices: Vec<_> = mesh
        .vertices
        .iter()
        .map(|v| {
            let inf = v.influence.unwrap();
            influences.push(u32::from_le_bytes(inf.joints));
            influences.push(u32::from_le_bytes(inf.weights.map(|w| (255. * w) as u8)));
            Vertex44B {
                position: v.position,
                normal: [0., 0., 1.],
                tangent: [32767, 0, 0, 32767],
                uv: v.uv,
                surface: v.surface,
            }
        })
        .collect();
    let lods = [LodRange48B {
        vertex_count: 3,
        ..LodRange48B::zeroed()
    }];
    let input = DeformInput {
        mesh: DeformMeshView {
            vertices: &vertices,
            influences: &influences,
            influence_words: 2,
            spans: &[],
            deltas: &[],
            scales: &[],
            lods: &lods,
        },
        lod: 0,
        palette: &asset.nodes[1].palette,
        morph_weights: &[],
    };
    let mut out = Vec::new();
    deform_lod(&input, &mut out).unwrap();
    let root = Mat4::from_cols_array(&asset.nodes[asset.nodes[1].asset_root].global);
    let reference = [[10., 6., -1.], [10., 7., -1.], [9., 6., -1.]];
    assert_eq!(out.len(), reference.len());
    for (vertex, world) in out.iter().zip(reference) {
        let p = root.transform_point3(vertex.position.into());
        assert!(p.distance(world.into()) <= 0.00005, "{p:?} vs {world:?}");
    }
}

#[test]
fn reorder_remaps_every_stream_and_anchor_atomically() {
    let mut asset = import_bytes(&rig().bytes(), None).unwrap();
    let s = &mut asset.meshes[0][0];
    for (i, v) in s.vertices.iter_mut().enumerate() {
        v.normal = Some([i as f32; 3]);
        v.tangent = Some([i as f32; 4]);
        v.uv = [i as f32; 2];
        v.surface = [i as u8; 4];
        v.influence.as_mut().unwrap().joints[0] = i as u8;
    }
    let old = s.vertices.clone();
    let delta = |target| Delta {
        target,
        position: [1.; 3],
        normal: [0.; 3],
        tangent: [0.; 3],
    };
    s.spans = vec![0, 1, 1, 3];
    s.deltas = vec![delta(0), delta(1), delta(2)];
    s.anchors.push(Grm1Anchor {
        triangle: [2, 0, 1],
        barycentric: [0.2, 0.3, 0.5],
    });
    assert_eq!(reorder_streams(s, &[2, 0, 2]), Err(Error::Bounds));
    assert_eq!(s.vertices, old);
    reorder_streams(s, &[2, 0, 1]).unwrap();
    assert_eq!(s.vertices, [old[2], old[0], old[1]]);
    assert_eq!(s.spans, [0, 2, 3, 3]);
    assert_eq!(s.deltas, [delta(1), delta(2), delta(0)]);
    assert_eq!(s.indices, [1, 2, 0]);
    assert_eq!(s.anchors[0].triangle, [0, 1, 2]);
    assert_eq!(s.anchors[0].barycentric, [0.2, 0.3, 0.5]);
}

#[test]
fn legacy_static_loader_preserves_validation_errors() {
    let mut f = Fixture::triangle();
    f.doc["skins"] = json!([{"joints":[99]}]);
    assert_eq!(
        load_glb_bytes(&f.bytes()).err().unwrap(),
        "invalid glTF: skins[0].joints[0]: Index out of bounds;"
    );
    let mut f = Fixture::triangle();
    f.doc["animations"] =
        json!([{"samplers":[],"channels":[{"sampler":0,"target":{"node":0,"path":"scale"}}]}]);
    assert_eq!(
        load_glb_bytes(&f.bytes()).err().unwrap(),
        "invalid glTF: animations[0].channels[0].sampler: Index out of bounds;"
    );
    let mut f = Fixture::triangle();
    f.doc["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":99}]);
    assert_eq!(
        load_glb_bytes(&f.bytes()).err().unwrap(),
        "invalid glTF: meshes[0].primitives[0].targets[0].positions: Index out of bounds;"
    );
    assert!(load_glb_bytes(&rig().bytes()).is_ok());
}

#[test]
fn embedded_gltf_and_sparse_without_base() {
    let doc = json!({
        "asset":{"version":"2.0"},
        "buffers":[{"byteLength":28,"uri":"data:application/octet-stream;base64,AQIAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAA=="}],
        "bufferViews":[{"buffer":0,"byteLength":2},{"buffer":0,"byteOffset":4,"byteLength":24}],
        "accessors":[{"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0],
            "sparse":{"count":2,"indices":{"bufferView":0,"componentType":5121},"values":{"bufferView":1}}}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]
    });
    let asset = import_bytes(&serde_json::to_vec(&doc).unwrap(), None).unwrap();
    let vertices = &asset.meshes[0][0].vertices;
    assert_eq!(vertices[0].position, [0., 0., 0.]);
    assert_eq!(vertices[1].position, [1., 0., 0.]);
    assert_eq!(vertices[2].position, [0., 1., 0.]);
}

#[test]
fn meshopt_triangles_and_index_sequence_keep_unsigned_widths() {
    let mut triangle = vec![0xe1, 0xf0];
    triangle.resize(18, 0);
    for (mode, payload, stride, ty, expected) in [
        ("TRIANGLES", triangle, 2, 5123, [0, 1, 2]),
        (
            "INDICES",
            vec![0xd1, 8, 6, 4, 0, 0, 0, 0],
            4,
            5125,
            [2, 0, 1],
        ),
    ] {
        let mut f = Fixture::triangle();
        let offset = f.bin.len();
        f.bin.extend_from_slice(&payload);
        f.doc["buffers"] = json!([{"byteLength":f.bin.len()},{"byteLength":3*stride}]);
        f.doc["extensionsRequired"] = json!(["EXT_meshopt_compression"]);
        f.doc["bufferViews"].as_array_mut().unwrap().push(json!({
            "buffer":1,"byteLength":3*stride,"extensions":{"EXT_meshopt_compression":{
                "buffer":0,"byteOffset":offset,"byteLength":payload.len(),"mode":mode,"count":3,"byteStride":stride}}}));
        f.doc["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({"bufferView":1,"componentType":ty,"count":3,"type":"SCALAR"}));
        f.doc["meshes"][0]["primitives"][0]["indices"] = json!(1);
        assert_eq!(
            import_bytes(&f.bytes(), None).unwrap().meshes[0][0].indices,
            expected
        );
    }
}

#[test]
fn malformed_sparse_ranges_fail_before_codec() {
    let mut f = Fixture::triangle();
    f.doc["bufferViews"][0]["extensions"] = json!({"EXT_meshopt_compression":{
        "buffer":0,"byteLength":36,"count":3,"byteStride":12,"mode":"ATTRIBUTES"}});
    f.doc["accessors"][0]["sparse"] = json!({"count":2,
        "indices":{"bufferView":0,"componentType":5123},
        "values":{"bufferView":0,"byteOffset":16}});
    assert_eq!(import_bytes(&f.bytes(), None).unwrap_err(), Error::Bounds);
}

#[test]
fn meshopt_filter_runs_before_float_conversion() {
    let mut f = Fixture::triangle();
    f.bin = vec![0xa0];
    f.bin.resize(45, 0);
    f.bin[33..].copy_from_slice(&[2, 0, 0, 1, 3, 0, 0, 0, 4, 0, 0, 255]);
    f.doc["buffers"][0]["byteLength"] = json!(45);
    f.doc["bufferViews"][0]["extensions"] = json!({"EXT_meshopt_compression":{
        "buffer":0,"byteLength":45,"count":3,"byteStride":12,"mode":"ATTRIBUTES","filter":"EXPONENTIAL"}});
    let asset = import_bytes(&f.bytes(), None).unwrap();
    assert_eq!(asset.meshes[0][0].vertices[0].position, [4., 3., 2.]);
}
