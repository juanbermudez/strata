struct SkinBatch48 { u0: vec4u, u1: vec4u, u2: vec4u }
struct SkinJob16B { dst_vertex_base: u32, palette_row_base: u32, weight_vec4_base: u32, flags: u32 }
struct V44 { px: f32, py: f32, pz: f32, nx: f32, ny: f32, nz: f32, t01: u32, t23: u32, u: f32, v: f32, surface: u32 }

@group(3) @binding(0) var<uniform> batch: SkinBatch48;
@group(3) @binding(1) var<storage, read> jobs: array<SkinJob16B>;
@group(3) @binding(2) var<storage, read> src: array<V44>;
@group(3) @binding(3) var<storage, read> influences: array<u32>;
@group(3) @binding(4) var<storage, read> morph_blob: array<u32>;
@group(3) @binding(5) var<storage, read> pal_weights: array<vec4f>;
@group(3) @binding(6) var<storage, read_write> arena: array<V44>;

@compute @workgroup_size(64, 1, 1)
fn cs_deform(@builtin(global_invocation_id) gid: vec3u, @builtin(workgroup_id) wg: vec3u) {
    let vi = gid.x;
    if vi >= batch.u0.y { return; }
    let job = jobs[batch.u0.x + wg.y];
    let s = src[batch.u0.w + vi];
    var p = vec3f(s.px, s.py, s.pz);
    var n = vec3f(s.nx, s.ny, s.nz);
    let t01 = unpack2x16snorm(s.t01);
    let t23 = unpack2x16snorm(s.t23);
    var t = vec3f(t01.x, t01.y, t23.x);
    let t_sign = t23.y;
    if vi < batch.u0.z && (job.flags & 1u) != 0u {
        let row_beg = morph_blob[batch.u1.y + vi];
        let row_end = morph_blob[batch.u1.y + vi + 1u];
        for (var idx = row_beg; idx < row_end; idx = idx + 1u) {
            let d_off = batch.u1.z + idx * 4u;
            let w0 = morph_blob[d_off];
            let tgt = w0 & 0xFFFFu;
            let w = pal_weights[job.weight_vec4_base + (tgt >> 2u)][tgt & 3u];
            if abs(w) <= 1e-4 { continue; }
            let sc = batch.u1.w + tgt * 4u;
            let ps = vec3f(bitcast<f32>(morph_blob[sc]), bitcast<f32>(morph_blob[sc + 1u]), bitcast<f32>(morph_blob[sc + 2u]));
            let ns = bitcast<f32>(morph_blob[sc + 3u]);
            let d1 = unpack2x16snorm(morph_blob[d_off + 1u]);
            let d2 = unpack2x16snorm(morph_blob[d_off + 2u]);
            let d3 = unpack2x16snorm(morph_blob[d_off + 3u]);
            p += w * (vec3f(unpack2x16snorm(w0).y, d1.x, d1.y) * ps);
            n += w * (vec3f(d2.x, d2.y, d3.x) * ns);
        }
        n = normalize(n);
        t = normalize(t - n * dot(n, t));
    }
    var j_ids = vec4u(0u);
    var j_wts = vec4f(0.0);
    if (job.flags & 2u) == 0u {
        let iw = batch.u1.x + vi * 2u;
        let pj = influences[iw];
        j_ids = vec4u(pj & 0xFFu, (pj >> 8u) & 0xFFu, (pj >> 16u) & 0xFFu, pj >> 24u);
        j_wts = unpack4x8unorm(influences[iw + 1u]);
    } else {
        let iw = batch.u1.x + vi * 3u;
        let pj = influences[iw];
        j_ids = vec4u(pj & 0xFFu, (pj >> 8u) & 0xFFu, (pj >> 16u) & 0xFFu, pj >> 24u);
        j_wts = vec4f(unpack2x16unorm(influences[iw + 1u]), unpack2x16unorm(influences[iw + 2u]));
    }
    var r0 = vec4f(0.0); var r1 = vec4f(0.0); var r2 = vec4f(0.0);
    for (var c = 0u; c < 4u; c = c + 1u) {
        let wc = j_wts[c];
        if wc == 0.0 { break; }
        let b = job.palette_row_base + j_ids[c] * 3u;
        r0 += wc * pal_weights[b]; r1 += wc * pal_weights[b + 1u]; r2 += wc * pal_weights[b + 2u];
    }
    let hp = vec4f(p, 1.0);
    let pw = vec3f(dot(r0, hp), dot(r1, hp), dot(r2, hp));
    var m = transpose(mat3x3f(r0.xyz, r1.xyz, r2.xyz));
    var det = determinant(m);
    if abs(det) < 1e-6 {
        var found = false;
        for (var c = 0u; c < 4u; c = c + 1u) {
            if j_wts[c] <= 0.0 { break; }
            let cb = job.palette_row_base + j_ids[c] * 3u;
            let cand = transpose(mat3x3f(pal_weights[cb].xyz, pal_weights[cb + 1u].xyz, pal_weights[cb + 2u].xyz));
            let cdet = determinant(cand);
            if abs(cdet) >= 1e-6 { m = cand; det = cdet; found = true; break; }
        }
        if !found { m = mat3x3f(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), vec3f(0.0, 0.0, 1.0)); det = 1.0; }
    }
    let sgn = select(1.0, -1.0, det < 0.0);
    let cof = mat3x3f(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
    let nw = normalize(cof * n) * sgn;
    let tw_raw = m * t;
    let tw = normalize(tw_raw - nw * dot(nw, tw_raw));
    var o: V44;
    o.px = pw.x; o.py = pw.y; o.pz = pw.z;
    o.nx = nw.x; o.ny = nw.y; o.nz = nw.z;
    o.t01 = pack2x16snorm(tw.xy);
    o.t23 = pack2x16snorm(vec2f(tw.z, t_sign * sgn));
    o.u = s.u; o.v = s.v; o.surface = s.surface;
    arena[job.dst_vertex_base + vi] = o;
}
