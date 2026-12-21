use super::{decode::Data, json, Error::Bounds, Result};
use glam::Mat4;
use json::animation::Property;
use serde::{Serialize, Serializer};
use strata_anim::{Interpolation, MorphTrack};

#[derive(Debug, Serialize)]
pub struct Skin {
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<[f32; 16]>,
}

pub fn skin(data: &Data<'_>, skin: &json::Skin) -> Result<Skin> {
    let joints = skin.joints.iter().map(|id| id.value()).collect();
    let inverse_bind = (0..skin.joints.len())
        .map(|i| match skin.inverse_bind_matrices {
            Some(id) => data.floats(id, i),
            None => Ok(Mat4::IDENTITY.to_cols_array()),
        })
        .collect::<Result<_>>()?;
    Ok(Skin {
        joints,
        inverse_bind,
    })
}

#[derive(Debug, Serialize)]
pub struct Node {
    pub parent: Option<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub global: [f32; 16],
    /// The top-level ancestor supplies placement for this instance.
    pub asset_root: usize,
    pub palette: Vec<[f32; 12]>,
}

pub fn nodes(
    data: &Data<'_>,
    order: &[(usize, Option<usize>)],
    local: &[Mat4],
    skins: &[Skin],
) -> Result<Vec<Node>> {
    let mut globals = vec![Mat4::IDENTITY; local.len()];
    let mut roots = vec![0; local.len()];
    let mut parents = vec![None; local.len()];
    for &(i, parent) in order {
        parents[i] = parent;
        roots[i] = parent.map_or(i, |p| roots[p]);
        globals[i] = parent.map_or(local[i], |p| globals[p] * local[i]);
        if !globals[i].is_finite() {
            return Err(Bounds);
        }
    }
    data.root
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let mut palette = Vec::new();
            if let Some(id) = node.skin {
                let skin = &skins[id.value()];
                let inverse_root = globals[roots[i]].inverse();
                if !inverse_root.is_finite() {
                    return Err(Bounds);
                }
                palette.reserve_exact(skin.joints.len());
                for (&joint, bind) in skin.joints.iter().zip(&skin.inverse_bind) {
                    let m = inverse_root * globals[joint] * Mat4::from_cols_array(bind);
                    if !m.is_finite() {
                        return Err(Bounds);
                    }
                    let rows = m.transpose().to_cols_array();
                    palette.push(std::array::from_fn(|k| rows[k]));
                }
            }
            Ok(Node {
                parent: parents[i],
                mesh: node.mesh.map(|id| id.value()),
                skin: node.skin.map(|id| id.value()),
                global: globals[i].to_cols_array(),
                asset_root: roots[i],
                palette,
            })
        })
        .collect()
}

fn interpolation<S: Serializer>(i: &Interpolation, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(match i {
        Interpolation::Step => "STEP",
        Interpolation::Linear => "LINEAR",
        Interpolation::CubicSpline => "CUBICSPLINE",
    })
}

#[derive(Debug, Serialize)]
pub struct Channel {
    pub node: usize,
    pub path: Property,
    #[serde(serialize_with = "interpolation")]
    pub interp: Interpolation,
    pub times: Vec<f32>,
    /// Consecutive components, retaining the three records per cubic key.
    pub values: Vec<f32>,
}

impl Channel {
    pub fn morph_tracks(&self) -> impl Iterator<Item = MorphTrack> + '_ {
        let records = self.times.len()
            * if self.interp == Interpolation::CubicSpline {
                3
            } else {
                1
            };
        let width = if self.path == Property::MorphTargetWeights {
            self.values.len() / records
        } else {
            0
        };
        (0..width).map(move |target| MorphTrack {
            target: target as u16,
            interp: self.interp,
            times: self.times.clone(),
            values: self
                .values
                .iter()
                .skip(target)
                .step_by(width)
                .copied()
                .collect(),
        })
    }
}

pub fn channel(
    data: &Data<'_>,
    anim: &json::Animation,
    c: &json::animation::Channel,
) -> Result<Channel> {
    let sampler = &anim.samplers[c.sampler.value()];
    let interp = match sampler.interpolation.unwrap() {
        json::animation::Interpolation::Step => Interpolation::Step,
        json::animation::Interpolation::Linear => Interpolation::Linear,
        json::animation::Interpolation::CubicSpline => Interpolation::CubicSpline,
    };
    let node = c.target.node.value();
    let path = c.target.path.unwrap();
    let count = data.root.accessors[sampler.input.value()].count.0 as usize;
    let mut times = Vec::with_capacity(count);
    for i in 0..count {
        let [t] = data.floats(sampler.input, i)?;
        if t < 0. || times.last().is_some_and(|&p| p >= t) {
            return Err(Bounds);
        }
        times.push(t);
    }
    let out = &data.root.accessors[sampler.output.value()];
    let mut values = Vec::with_capacity(out.count.0 as usize * out.type_.unwrap().multiplicity());
    for i in 0..out.count.0 as usize {
        match path {
            Property::Translation | Property::Scale => {
                values.extend(data.floats::<3>(sampler.output, i)?)
            }
            Property::Rotation => values.extend(data.floats::<4>(sampler.output, i)?),
            Property::MorphTargetWeights => values.extend(data.floats::<1>(sampler.output, i)?),
        }
    }
    Ok(Channel {
        node,
        path,
        interp,
        times,
        values,
    })
}

#[derive(Debug, Serialize)]
pub struct Clip {
    pub channels: Vec<Channel>,
    pub morph_tracks: Vec<MorphChannel>,
}

#[derive(Debug, Serialize)]
pub struct MorphChannel {
    pub node: usize,
    #[serde(serialize_with = "serialize_track")]
    pub track: MorphTrack,
}

fn serialize_track<S: Serializer>(
    track: &MorphTrack,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Track<'a> {
        target: u16,
        #[serde(serialize_with = "interpolation")]
        interp: Interpolation,
        times: &'a [f32],
        values: &'a [f32],
    }
    Track {
        target: track.target,
        interp: track.interp,
        times: &track.times,
        values: &track.values,
    }
    .serialize(s)
}

pub fn clip(data: &Data<'_>, anim: &json::Animation) -> Result<Clip> {
    let mut channels = Vec::new();
    let mut morph_tracks = Vec::new();
    for c in &anim.channels {
        let channel = channel(data, anim, c)?;
        if channel.path == Property::MorphTargetWeights {
            morph_tracks.extend(channel.morph_tracks().map(|track| MorphChannel {
                node: channel.node,
                track,
            }));
        } else {
            channels.push(channel);
        }
    }
    Ok(Clip {
        channels,
        morph_tracks,
    })
}
