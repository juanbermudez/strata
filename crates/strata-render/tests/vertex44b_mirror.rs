use core::mem::{align_of, offset_of, size_of};
use strata_asset::abi::Vertex44B as AssetVertex44B;
use strata_render::geometry::Vertex44B as RenderVertex44B;

#[test]
fn vertex44b_mirror_is_byte_identical() {
    assert_eq!(size_of::<RenderVertex44B>(), 44);
    assert_eq!(size_of::<AssetVertex44B>(), 44);
    assert_eq!(align_of::<RenderVertex44B>(), align_of::<AssetVertex44B>());
    assert_eq!(
        [
            offset_of!(RenderVertex44B, position),
            offset_of!(RenderVertex44B, normal),
            offset_of!(RenderVertex44B, tangent),
            offset_of!(RenderVertex44B, uv),
            offset_of!(RenderVertex44B, surface),
        ],
        [
            offset_of!(AssetVertex44B, position),
            offset_of!(AssetVertex44B, normal),
            offset_of!(AssetVertex44B, tangent),
            offset_of!(AssetVertex44B, uv),
            offset_of!(AssetVertex44B, surface),
        ]
    );
    let r = RenderVertex44B {
        position: [1.25, -2.5, 3.75],
        normal: [0.0, 0.6, 0.8],
        tangent: [32767, -1234, 567, -32767],
        uv: [0.25, 0.75],
        surface: [200, 128, 64, 32],
    };
    let bytes = bytemuck::bytes_of(&r);
    let a: AssetVertex44B = bytemuck::pod_read_unaligned(bytes);
    assert_eq!(bytemuck::bytes_of(&a), bytes);
    assert_eq!(a.position, r.position);
    assert_eq!(a.normal, r.normal);
    assert_eq!(a.tangent, r.tangent);
    assert_eq!(a.uv, r.uv);
    assert_eq!(a.surface, r.surface);
}
