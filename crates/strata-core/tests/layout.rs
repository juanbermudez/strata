use strata_core::*;

#[test]
fn packed_pose_fx_building_and_delta_layouts_match_consumers() {
    use core::mem::{align_of, offset_of, size_of};
    assert_eq!(
        (size_of::<PoseInstance80B>(), align_of::<PoseInstance80B>()),
        (80, 16)
    );
    assert_eq!(
        (size_of::<FxEvent32B>(), align_of::<FxEvent32B>()),
        (32, 16)
    );
    assert_eq!(offset_of!(PoseInstance80B, meta0), 48);
    assert_eq!(offset_of!(FxEvent32B, dir_x), 16);
    assert_eq!(offset_of!(BuildingState16B, archetype_id), 12);
    let building = BuildingState16B::new_volumetric(12, 3, 0xf0e1_d2c3_b4a5_9687);
    assert_eq!(building.to_u32_words(), [0xb4a5_9687, 0xf0e1_d2c3]);

    let delta = EntityDelta24B {
        entity_id: 0x0403_0201,
        pos_x_mm: -2,
        pos_z_mm: -3,
        pos_y_mm: 0x0605,
        yaw_q16: 0x0807,
        vel_q8: -4,
        state_bits: 0x0c0b_0a09,
        value_a: 0x0d,
        value_b: 0x0e,
        flags: 0x0f,
        classification: 0x10,
    };
    let bytes = [
        1, 2, 3, 4, 254, 255, 255, 255, 253, 255, 5, 6, 7, 8, 252, 255, 9, 10, 11, 12, 13, 14, 15,
        16,
    ];
    assert_eq!(delta.to_bytes(), bytes);
    assert_eq!(EntityDelta24B::from_bytes(bytes), delta);
}

#[test]
fn affine_and_homogeneous_rows_and_columns_agree() {
    let rows = [[1., 2., 3., 4.], [5., 6., 7., 8.], [9., 10., 11., 12.]];
    let affine = Mat3x4::from_rows(rows);
    assert_eq!(
        affine.to_cols(),
        [[1., 5., 9.], [2., 6., 10.], [3., 7., 11.], [4., 8., 12.]]
    );
    assert_eq!(Mat3x4::from_cols(affine.to_cols()).to_rows(), rows);
    let m = Mat4::from(affine);
    assert_eq!(Mat4::from_cols(m.to_cols()), m);
    assert_eq!(m * Mat4::IDENTITY, m);
    assert_eq!(
        m.transform(Vec4::new(1., 2., 3., 1.)),
        Vec4::new(18., 46., 74., 1.)
    );
}

#[test]
fn bounded_buffers_preserve_order_and_report_capacity() {
    fn pose(mesh: u16, instance: f32) -> PoseInstance80B {
        PoseInstance80B::from_mat(&Mat3x4::IDENTITY, mesh, 0., 0., 0., 0., 0, instance, 0.)
    }
    let mut poses = PoseBuffer::<3, 2>::new();
    for (mesh, instance) in [(1, 5.), (0, 8.), (1, 10.)] {
        assert!(poses.try_push(pose(mesh, instance)));
    }
    assert!(!poses.try_push(pose(0, 11.)));
    poses.finalize_sorted();
    assert_eq!(poses.mesh_ranges, [[0, 1], [1, 2]]);
    let order: Vec<_> = poses.sorted_slice().iter().map(|p| p.meta1[2]).collect();
    assert_eq!(order, [8., 5., 10.]);
    poses.clear();
    assert!(poses.sorted_slice().is_empty() && poses.len_ok());
    assert!(!PoseBuffer::<1, 0>::new().try_push(pose(0, 0.)));
    let mut fx = FxEventRing::<1>::new();
    fx.push(FxEvent32B {
        kind: 3,
        ..FxEvent32B::default()
    });
    fx.push(FxEvent32B {
        kind: 5,
        ..FxEvent32B::default()
    });
    assert_eq!(fx.as_slice()[0].kind, 3);
    assert_eq!(fx.dropped, 1);
}

#[test]
fn scars_overwrite_oldest_and_keep_local_metadata() {
    let mut scars = ScarDecalRing::<2>::default();
    let mut empty = ScarDecalRing::<0>::default();
    for generation in 1..=3 {
        let mark = ScarDecal3D {
            owner: 9,
            generation,
            position: Vec3::new(1., 2., 3.),
            normal: Vec3::new(0., 1., 0.),
            radius: 0.5,
            heat: 0.75,
            age: 0.,
        };
        scars.push(mark);
        empty.push(mark);
    }
    empty.advance_age(1.0);
    assert!(empty.is_empty());
    scars.advance_age(0.25);
    assert_eq!(
        scars.iter().map(|p| p.generation).collect::<Vec<_>>(),
        [2, 3]
    );
    assert!(scars
        .iter()
        .all(|p| p.owner == 9 && p.age == 0.25 && p.position.z == 3.));
    let mut damage = LocalizedDamageState::new([50, 100]);
    damage.slots[0].set_flags(0x1b);
    damage.slots[0].set_part_state(PartState::S2Crippled);
    assert_eq!(damage.slots[0].flags(), 0x1b);
    assert_eq!(damage.slots[0].part_state(), PartState::S2Crippled);
}
