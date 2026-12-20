use bytemuck::Zeroable;
use strata_asset::*;

fn digest(hex: &str) -> [u8; 32] {
    core::array::from_fn(|index| u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).unwrap())
}

#[test]
fn sha256_nist_vectors() {
    assert_eq!(
        RigContract::family_digest(b"abc"),
        digest("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
    );
    assert_eq!(
        RigContract::family_digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        digest("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"),
    );
}

fn rig() -> (RigContract, Str2Mesh) {
    let names = [
        "neck",
        "head",
        "upper_left",
        "lower_right",
        "jaw",
        "eye_right",
        "eye_left",
        "upper_right",
        "lower_left",
        "é",
    ];
    let names_hash = digest("006db52634442e3b2b5072a7d2793ac29a3e1d76b880d67f134da3ac1ed8f6be");
    let role_flags = [
        0,
        JOINT_FLAG_LOOK_AT_HEAD,
        JOINT_FLAG_EYELID_UPPER,
        JOINT_FLAG_EYELID_LOWER,
        JOINT_FLAG_JAW,
        JOINT_FLAG_LOOK_AT_EYE,
        JOINT_FLAG_LOOK_AT_EYE,
        JOINT_FLAG_EYELID_UPPER,
        JOINT_FLAG_EYELID_LOWER,
        0,
    ];
    let family_sha256 = RigContract::family_digest(br#"{"name":"example"}"#);
    let mut mesh = Str2Mesh {
        kind: STR2_KIND_DEFORMABLE_MESH,
        influence_words: 2,
        rig_contract_ref: Some(RigContractRef64B {
            family_sha256,
            joint_names_sha256: names_hash,
        }),
        inverse_binds: vec![Ibind48B::zeroed(); names.len()],
        joint_bounds: vec![JointBounds32B::zeroed(); names.len()],
        twist_links: vec![TwistLink32B {
            source: 0,
            target: 1,
            axis_local: [1.0, 0.0, 0.0],
            ..TwistLink32B::zeroed()
        }],
        corrective_drivers: vec![CorrDriver32B {
            joint_count: 1,
            ..CorrDriver32B::zeroed()
        }],
        corrective_joints: vec![CorrJoint32B {
            joint: 4,
            ..CorrJoint32B::zeroed()
        }],
        ..Str2Mesh::default()
    };
    for (index, (name, flags)) in names.iter().zip(role_flags).enumerate() {
        mesh.joints.push(SkelJoint64B {
            parent: if index == 0 { NO_PARENT } else { 0 },
            name_off: mesh.names.len() as u32,
            name_len: name.len() as u32,
            flags,
            ..SkelJoint64B::zeroed()
        });
        mesh.names.extend_from_slice(name.as_bytes());
    }
    let contract = RigContract {
        family_sha256,
        joint_names: names.map(str::to_owned).to_vec(),
        parents: mesh.joints.iter().map(|joint| joint.parent).collect(),
        roles: vec![
            (JointRole::Neck, 0),
            (JointRole::Head, 1),
            (JointRole::EyelidUpperL, 2),
            (JointRole::EyelidLowerR, 3),
            (JointRole::Jaw, 4),
            (JointRole::EyeR, 5),
            (JointRole::EyeL, 6),
            (JointRole::EyelidUpperR, 7),
            (JointRole::EyelidLowerL, 8),
        ],
        uniform_scale: true,
        max_influences: 4,
    };
    (contract, mesh)
}

fn round_trip(mesh: &Str2Mesh) -> Str2Mesh {
    let bytes = Str2Writer::encode_mesh(mesh).unwrap();
    read_str2(&bytes, ReadProfile::Web).unwrap()
}

#[test]
fn one_contract_accepts_two_proportion_variants() {
    let (contract, mut mesh) = rig();
    mesh.inverse_binds[1].rows[0] = [1.0, 0.0, 0.0, -0.1];
    let first = round_trip(&mesh);
    mesh.inverse_binds[1].rows[0][3] = -0.125;
    mesh.joints[1].rest_t[0] = 0.125;
    let second = round_trip(&mesh);
    assert_ne!(first.inverse_binds, second.inverse_binds);
    contract.verify(&first).unwrap();
    verify(&contract, &second).unwrap();
}

#[test]
fn checks_rgct_digests_and_presence() {
    let (contract, mut mesh) = rig();
    let reference = mesh.rig_contract_ref.take().unwrap();
    assert_eq!(
        contract.verify(&mesh).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    let mut wrong_family = reference;
    wrong_family.family_sha256[0] ^= 1;
    mesh.rig_contract_ref = Some(wrong_family);
    assert_eq!(
        contract.verify(&mesh).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    let mut wrong_names = reference;
    wrong_names.joint_names_sha256[0] ^= 1;
    mesh.rig_contract_ref = Some(wrong_names);
    assert_eq!(
        contract.verify(&mesh).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );
}

#[test]
fn detects_name_parent_and_role_mismatches() {
    let (contract, mesh) = rig();
    let mut invalid = mesh.clone();
    invalid.names[0] = b'x';
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    invalid = mesh.clone();
    invalid.joints[0].name_off = u32::MAX;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    invalid = mesh.clone();
    invalid.joints[2].parent = 1;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    invalid = mesh.clone();
    invalid.joints[1].flags = 0;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    invalid = mesh;
    invalid.joints[0].flags = JOINT_FLAG_LOOK_AT_EYE;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );
}

#[test]
fn checks_unit_axes_and_rig_joint_bounds() {
    let (mut contract, mesh) = rig();
    let mut invalid = mesh.clone();
    invalid.twist_links[0].axis_local = [1.00005, 0.0, 0.0];
    contract.verify(&invalid).unwrap();
    for axis in [
        [0.98, 0.0, 0.0],
        [f32::NAN, 0.0, 0.0],
        [f32::INFINITY, 0.0, 0.0],
    ] {
        invalid.twist_links[0].axis_local = axis;
        assert_eq!(
            contract.verify(&invalid).unwrap_err().code(),
            AssetCode::RigTwistAxis
        );
    }

    let joint_count = mesh.joints.len() as u32;
    invalid = mesh.clone();
    invalid.twist_links[0].source = joint_count;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );
    invalid = mesh.clone();
    invalid.twist_links[0].target = joint_count;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    invalid = mesh.clone();
    invalid.corrective_drivers[0].joint_start = u32::MAX;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );
    invalid = mesh.clone();
    invalid.corrective_joints[0].joint = joint_count;
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );

    invalid = mesh.clone();
    invalid.joints.resize(257, SkelJoint64B::zeroed());
    assert_eq!(
        contract.verify(&invalid).unwrap_err().code(),
        AssetCode::RigJointLimit
    );

    contract.roles.push((JointRole::Jaw, joint_count));
    assert_eq!(
        contract.verify(&mesh).unwrap_err().code(),
        AssetCode::RigContractMismatch
    );
}
