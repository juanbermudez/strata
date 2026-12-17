//! Skeleton hierarchy, bone sockets and GPU skinning palettes.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use strata_core::{DetHasher, Mat3x4};

use crate::xform::{hash_mat3x4, mat3x4_inverse, mat3x4_mul, JointTransform};

/// Hard cap on joints per skeleton (fits `JointId(u16)` and GPU palettes).
pub const MAX_JOINTS: usize = 256;

/// Index of a joint inside its [`Skeleton`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JointId(pub u16);

impl JointId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// One joint: name, parent link, bind-pose local transform and inverse bind matrix.
#[derive(Clone, Debug, PartialEq)]
pub struct JointDef {
    pub name: String,
    pub parent: Option<JointId>,
    pub rest_local: JointTransform,
    pub inverse_bind: Mat3x4,
}

/// A named attachment point riding on a joint (props, cameras, effects).
#[derive(Clone, Debug, PartialEq)]
pub struct BoneSocket {
    pub name: String,
    pub joint: JointId,
    pub local_offset: JointTransform,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkeletonError {
    Empty,
    TooManyJoints {
        count: usize,
    },
    /// Joints must be listed parent-before-child.
    ParentNotBeforeChild {
        joint: u16,
        parent: u16,
    },
    DuplicateJointName(String),
    SocketJointOutOfRange {
        socket: String,
        joint: u16,
    },
    DuplicateSocketName(String),
    SingularRestPose {
        joint: u16,
    },
}

/// Per-joint transforms relative to each parent.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalPose {
    pub joints: Vec<JointTransform>,
}

/// Per-joint transforms in model space.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelPose {
    pub joints: Vec<Mat3x4>,
}

/// Contiguous GPU-ready palette: `matrices[i] = model[i] * inverse_bind[i]`.
#[derive(Clone, Debug, PartialEq)]
pub struct SkinningPalette {
    pub matrices: Vec<Mat3x4>,
}

impl SkinningPalette {
    pub fn hash_into(&self, h: &mut DetHasher) {
        h.write_u64(self.matrices.len() as u64);
        for m in &self.matrices {
            hash_mat3x4(h, m);
        }
    }
}

/// Validated joint hierarchy plus sockets.
#[derive(Clone, Debug, PartialEq)]
pub struct Skeleton {
    joints: Vec<JointDef>,
    sockets: Vec<BoneSocket>,
    joint_names: BTreeMap<String, JointId>,
    socket_names: BTreeMap<String, usize>,
}

impl Skeleton {
    /// Validates topology (parent-before-child, unique names, `<= MAX_JOINTS`).
    pub fn new(joints: Vec<JointDef>, sockets: Vec<BoneSocket>) -> Result<Self, SkeletonError> {
        if joints.is_empty() {
            return Err(SkeletonError::Empty);
        }
        if joints.len() > MAX_JOINTS {
            return Err(SkeletonError::TooManyJoints {
                count: joints.len(),
            });
        }
        let mut joint_names = BTreeMap::new();
        for (i, j) in joints.iter().enumerate() {
            if let Some(p) = j.parent {
                if p.index() >= i {
                    return Err(SkeletonError::ParentNotBeforeChild {
                        joint: i as u16,
                        parent: p.0,
                    });
                }
            }
            if joint_names
                .insert(j.name.clone(), JointId(i as u16))
                .is_some()
            {
                return Err(SkeletonError::DuplicateJointName(j.name.clone()));
            }
        }
        let mut socket_names = BTreeMap::new();
        for (i, s) in sockets.iter().enumerate() {
            if s.joint.index() >= joints.len() {
                return Err(SkeletonError::SocketJointOutOfRange {
                    socket: s.name.clone(),
                    joint: s.joint.0,
                });
            }
            if socket_names.insert(s.name.clone(), i).is_some() {
                return Err(SkeletonError::DuplicateSocketName(s.name.clone()));
            }
        }
        Ok(Self {
            joints,
            sockets,
            joint_names,
            socket_names,
        })
    }

    /// Like [`Skeleton::new`], but derives every `inverse_bind` from the rest pose.
    pub fn with_rest_bind(
        mut joints: Vec<JointDef>,
        sockets: Vec<BoneSocket>,
    ) -> Result<Self, SkeletonError> {
        let probe = Self::new(joints.clone(), Vec::new())?;
        let model = probe.model_pose(&probe.rest_pose());
        for (i, (j, m)) in joints.iter_mut().zip(model.joints.iter()).enumerate() {
            j.inverse_bind =
                mat3x4_inverse(m).ok_or(SkeletonError::SingularRestPose { joint: i as u16 })?;
        }
        Self::new(joints, sockets)
    }

    #[inline]
    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    pub fn joints(&self) -> &[JointDef] {
        &self.joints
    }

    pub fn sockets(&self) -> &[BoneSocket] {
        &self.sockets
    }

    pub fn find_joint(&self, name: &str) -> Option<JointId> {
        self.joint_names.get(name).copied()
    }

    pub fn find_socket(&self, name: &str) -> Option<&BoneSocket> {
        self.socket_names.get(name).map(|&i| &self.sockets[i])
    }

    pub fn parent(&self, joint: JointId) -> Option<JointId> {
        self.joints.get(joint.index()).and_then(|j| j.parent)
    }

    /// True when `joint == ancestor` or `ancestor` is on the parent chain of `joint`.
    pub fn is_in_subtree(&self, joint: JointId, ancestor: JointId) -> bool {
        let mut cur = Some(joint);
        while let Some(j) = cur {
            if j == ancestor {
                return true;
            }
            cur = self.parent(j);
        }
        false
    }

    pub fn rest_pose(&self) -> LocalPose {
        LocalPose {
            joints: self.joints.iter().map(|j| j.rest_local).collect(),
        }
    }

    pub fn rest_locals(&self) -> Vec<JointTransform> {
        self.joints.iter().map(|j| j.rest_local).collect()
    }

    /// Local -> model space. Missing local entries fall back to the rest pose.
    pub fn model_pose(&self, local: &LocalPose) -> ModelPose {
        let mut out = ModelPose {
            joints: Vec::with_capacity(self.joints.len()),
        };
        self.model_pose_into(&local.joints, &mut out);
        out
    }

    pub fn model_pose_into(&self, local: &[JointTransform], out: &mut ModelPose) {
        out.joints.clear();
        for (i, def) in self.joints.iter().enumerate() {
            let lm = local.get(i).unwrap_or(&def.rest_local).to_mat3x4();
            let m = match def.parent {
                Some(p) => mat3x4_mul(&out.joints[p.index()], &lm),
                None => lm,
            };
            out.joints.push(m);
        }
    }

    pub fn skinning_palette(&self, model: &ModelPose) -> SkinningPalette {
        let mut out = SkinningPalette {
            matrices: Vec::with_capacity(self.joints.len()),
        };
        self.skinning_palette_into(model, &mut out);
        out
    }

    pub fn skinning_palette_into(&self, model: &ModelPose, out: &mut SkinningPalette) {
        out.matrices.clear();
        for (def, m) in self.joints.iter().zip(model.joints.iter()) {
            out.matrices.push(mat3x4_mul(m, &def.inverse_bind));
        }
    }

    /// Model-space transform of a named socket.
    pub fn socket_transform(&self, model: &ModelPose, socket_name: &str) -> Option<Mat3x4> {
        let s = self.find_socket(socket_name)?;
        let joint = model.joints.get(s.joint.index())?;
        Some(mat3x4_mul(joint, &s.local_offset.to_mat3x4()))
    }
}

/// WGSL reference for 4-influence linear blend skinning against a
/// [`SkinningPalette`] uploaded as row-major `Mat3x4` (three `vec4` rows).
pub const WGSL_SKINNING_SNIPPET: &str = r#"
struct SkinMat3x4 {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
};

@group(2) @binding(0) var<storage, read> skin_palette: array<SkinMat3x4>;

fn skin_point(m: SkinMat3x4, p: vec3<f32>) -> vec3<f32> {
    let h = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(m.r0, h), dot(m.r1, h), dot(m.r2, h));
}

fn skin_dir(m: SkinMat3x4, d: vec3<f32>) -> vec3<f32> {
    let h = vec4<f32>(d, 0.0);
    return vec3<f32>(dot(m.r0, h), dot(m.r1, h), dot(m.r2, h));
}

struct SkinnedVertex {
    position: vec3<f32>,
    normal: vec3<f32>,
};

fn skin_vertex(
    position: vec3<f32>,
    normal: vec3<f32>,
    joints: vec4<u32>,
    weights: vec4<f32>,
) -> SkinnedVertex {
    let w = weights / max(weights.x + weights.y + weights.z + weights.w, 1e-6);
    var p = vec3<f32>(0.0);
    var n = vec3<f32>(0.0);
    for (var i = 0u; i < 4u; i = i + 1u) {
        let m = skin_palette[joints[i]];
        p = p + skin_point(m, position) * w[i];
        n = n + skin_dir(m, normal) * w[i];
    }
    return SkinnedVertex(p, normalize(n));
}
"#;
