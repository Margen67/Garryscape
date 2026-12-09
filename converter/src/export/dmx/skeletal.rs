// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rigid skinning of cache poses without changing their render geometry.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "Source joint indices and rigid geometric transforms"
)]

use super::{mesh_body, Dmx};
use crate::region::{Triangle, Vertex};
use glam::{Mat3, Quat, Vec3};
use std::collections::BTreeMap;

/// One rigid transform in a native cache pose.
#[derive(Clone, Copy)]
struct Transform {
    /// Rotation relative to the bind pose.
    rotation: Quat,
    /// Translation after rotating the bind pose.
    translation: Vec3,
}

/// All animation data for one DMX mesh.
pub(super) struct Motion {
    /// Joint index for each emitted bind vertex.
    joints: Vec<usize>,
    /// Independent rigid joint tracks, one transform per authored pose.
    tracks: Vec<Vec<Transform>>,
    /// Cache durations in 50 Hz ticks.
    durations: Vec<u16>,
    /// Whether the first pose follows the last.
    looping: bool,
}

impl Motion {
    /// Reserve deterministic DMX element IDs outside the mesh's material IDs.
    pub(super) const LIST: usize = 100_000;
    /// Return joint element IDs, including the two associated transforms.
    pub(super) const fn bone(index: usize) -> usize {
        Self::LIST + 100 + index * 10
    }

    /// Stream the skin joint indices in mesh vertex order.
    pub(super) fn vertex_joint(&self, index: usize) -> usize {
        self.joints[index]
    }

    /// List the DMX element IDs of the skin joints.
    pub(super) fn joint_ids(&self) -> impl Iterator<Item = usize> + use<> {
        (0..self.tracks.len()).map(Self::bone)
    }

    /// Write the joint skeleton and its native pose channels.
    pub(super) fn write(&self, dmx: &mut Dmx) {
        let clip = Self::LIST + 1;
        let time = Self::LIST + 2;
        let ticks: usize = self.durations.iter().map(|&ticks| usize::from(ticks)).sum();
        dmx.begin("DmeAnimationList", Self::LIST, "animations");
        dmx.refs("animations", &[clip]);
        dmx.end();
        dmx.begin("DmeChannelsClip", clip, "idle");
        dmx.reference("timeFrame", time);
        dmx.field("frameRate", "int", "50");
        dmx.refs(
            "channels",
            &self
                .joint_ids()
                .flat_map(|id| [id + 3, id + 6])
                .collect::<Vec<_>>(),
        );
        dmx.end();
        dmx.begin("DmeTimeFrame", time, "time");
        dmx.field("durationTime", "int", &(ticks * 200).to_string());
        dmx.field("scale", "float", "1");
        dmx.end();
        for (id, track) in self.joint_ids().zip(&self.tracks) {
            let name = format!("cache_joint_{id}");
            dmx.begin("DmeJoint", id, &name);
            dmx.reference("transform", id + 1);
            dmx.refs("children", &[]);
            dmx.end();
            dmx.transform(id + 1, &name);
            dmx.transform(id + 2, &name);

            let mut keys = Vec::with_capacity(track.len() * 2 + 1);
            let mut tick = 0;
            for (&pose, &length) in track.iter().zip(&self.durations) {
                let duration = usize::from(length);
                keys.push((tick, pose));
                if duration > 1 {
                    keys.push((tick + duration - 1, pose));
                }
                tick += duration;
            }
            let last = if self.looping {
                track[0]
            } else {
                track[track.len() - 1]
            };
            keys.push((tick, last));
            channel(dmx, id + 3, id + 1, "position", "Vector3", &keys, |pose| {
                pose.translation.to_array()
            });
            channel(
                dmx,
                id + 6,
                id + 1,
                "orientation",
                "Quaternion",
                &keys,
                |pose| pose.rotation.to_array(),
            );
        }
    }
}

/// Write one transform attribute's animation channel.
fn channel<const SIZE: usize>(
    dmx: &mut Dmx,
    id: usize,
    joint: usize,
    attribute: &str,
    kind: &str,
    keys: &[(usize, Transform)],
    value: impl Fn(Transform) -> [f32; SIZE],
) {
    let samples: Vec<_> = keys
        .iter()
        .map(|&(tick, pose)| (tick, value(pose).map(f32::to_bits)))
        .collect();
    // Keep both ends of a constant run so transitions still occur on the native ticks.
    let keep = |&(index, sample): &(usize, &(usize, [u32; SIZE]))| {
        let previous = index.checked_sub(1).and_then(|prior| samples.get(prior));
        let next = samples.get(index.saturating_add(1));
        previous.is_none_or(|prior| prior.1 != sample.1)
            || next.is_none_or(|following| following.1 != sample.1)
    };
    dmx.begin("DmeChannel", id, attribute);
    dmx.reference("toElement", joint);
    dmx.reference("log", id + 1);
    dmx.field("toAttribute", "string", attribute);
    dmx.field("mode", "int", "1");
    dmx.end();
    dmx.begin(&format!("Dme{kind}Log"), id + 1, attribute);
    dmx.refs("layers", &[id + 2]);
    dmx.end();
    dmx.begin(&format!("Dme{kind}LogLayer"), id + 2, attribute);
    dmx.array(
        "times",
        "int",
        samples
            .iter()
            .enumerate()
            .filter(keep)
            .map(|(_, sample)| (sample.0 * 200).to_string()),
    );
    dmx.array(
        "values",
        &kind.to_ascii_lowercase(),
        samples.iter().enumerate().filter(keep).map(|(_, sample)| {
            sample
                .1
                .map(|component| f32::from_bits(component).to_string())
                .join(" ")
        }),
    );
    dmx.end();
}

/// Orthonormal axes from a nondegenerate triangle.
fn basis(positions: [Vec3; 3]) -> Option<Mat3> {
    let [origin, end, side] = positions;
    let along = (end - origin).try_normalize()?;
    let normal = along.cross(side - origin).try_normalize()?;
    Some(Mat3::from_cols(along, normal.cross(along), normal))
}

/// Fit one rigid transform to a triangle and check native rounding and normals.
fn fit(base: &Triangle, face: &Triangle) -> Option<Transform> {
    let from = base.vertices.map(|vertex| Vec3::from(vertex.pos));
    let to = face.vertices.map(|vertex| Vec3::from(vertex.pos));
    let rotation = Quat::from_mat3(&(basis(to)? * basis(from)?.transpose())).normalize();
    let mean = |positions: [Vec3; 3]| positions.into_iter().sum::<Vec3>() / 3.;
    let translation = mean(to) - rotation * mean(from);
    let pose = Transform {
        rotation,
        translation,
    };
    matches(base, face, pose).then_some(pose)
}

/// Measure against the cache pose in Source units.
fn matches(base: &Triangle, face: &Triangle, pose: Transform) -> bool {
    base.vertices
        .iter()
        .zip(face.vertices)
        .all(|(original, target)| matches_vertex(*original, target, pose))
}

/// Compare an animated vertex and its rotated normal.
fn matches_vertex(original: Vertex, target: Vertex, pose: Transform) -> bool {
    (pose.rotation * Vec3::from(original.pos) + pose.translation)
        .abs_diff_eq(Vec3::from(target.pos), 0.04)
        && (pose.rotation * Vec3::from(original.normal))
            .abs_diff_eq(Vec3::from(target.normal), 0.13)
}

/// Fit a joint directly to a nonrigid vertex trajectory.
fn vertex_track(original: Vertex, targets: impl Iterator<Item = Vertex>) -> Option<Vec<Transform>> {
    let normal = Vec3::from(original.normal).try_normalize()?;
    let position = Vec3::from(original.pos);
    targets
        .map(|target| {
            let direction = Vec3::from(target.normal).try_normalize()?;
            let rotation = Quat::from_rotation_arc(normal, direction);
            let translation = Vec3::from(target.pos) - rotation * position;
            Some(Transform {
                rotation,
                translation,
            })
        })
        .collect()
}

/// Insert a joint without exceeding the Source skeleton limit, including the common root.
fn register(tracks: &mut Vec<Vec<Transform>>, mut track: Vec<Transform>) -> Option<usize> {
    let index = tracks.len();
    if index >= 127 {
        return None;
    }
    let mut previous = Quat::IDENTITY;
    for pose in &mut track {
        if previous.dot(pose.rotation) < 0. {
            pose.rotation = -pose.rotation;
        }
        previous = pose.rotation;
    }
    tracks.push(track);
    Some(index)
}

/// Encode poses with immutable materials and sufficiently rigid geometry.
/// Keep pose switching for changing visibility or geometry that cannot be skinned faithfully.
pub(super) fn encode(
    frames: &[(u16, Vec<Triangle>)],
    names: &[String],
    looping: bool,
) -> Option<String> {
    let base = &frames.first()?.1;
    if base.is_empty()
        || frames
            .iter()
            .any(|frame| frame.0 == 0 || frame.1.len() != base.len())
    {
        return None;
    }
    let mut motion = Motion {
        joints: Vec::new(),
        tracks: Vec::new(),
        durations: frames.iter().map(|frame| frame.0).collect(),
        looping,
    };
    let mut vertices = Vec::new();
    let mut indices = BTreeMap::new();
    let mut faces = BTreeMap::<usize, Vec<[usize; 3]>>::new();
    for (index, face) in base.iter().enumerate() {
        let targets = frames.iter().map(|frame| &frame.1[index]);
        if targets.clone().any(|target| {
            face.material != target.material
                || face
                    .vertices
                    .iter()
                    .zip(target.vertices)
                    .any(|(left, right)| left.uv.map(f32::to_bits) != right.uv.map(f32::to_bits))
        }) {
            return None;
        }
        let existing = motion.tracks.iter().position(|track| {
            targets
                .clone()
                .zip(track)
                .all(|(target, &pose)| matches(face, target, pose))
        });
        let shared_joint = if let Some(found) = existing {
            Some(found)
        } else if let Some(rigid) = targets.clone().map(|target| fit(face, target)).collect() {
            Some(register(&mut motion.tracks, rigid)?)
        } else {
            None
        };
        let mut face_indices = [0; 3];
        for (corner, vertex) in face.vertices.into_iter().enumerate() {
            let joint = if let Some(shared) = shared_joint {
                shared
            } else {
                let animated = targets.clone().map(|target| target.vertices[corner]);
                let existing_vertex = motion.tracks.iter().position(|track| {
                    animated
                        .clone()
                        .zip(track)
                        .all(|(target, &pose)| matches_vertex(vertex, target, pose))
                });
                if let Some(found) = existing_vertex {
                    found
                } else {
                    register(&mut motion.tracks, vertex_track(vertex, animated)?)?
                }
            };
            face_indices[corner] = *indices
                .entry((
                    joint,
                    face.material,
                    vertex.pos.map(f32::to_bits),
                    vertex.normal.map(f32::to_bits),
                    vertex.uv.map(f32::to_bits),
                ))
                .or_insert_with(|| {
                    let vertex_id = vertices.len();
                    vertices.push(vertex);
                    motion.joints.push(joint + 2);
                    vertex_id
                });
        }
        faces.entry(face.material).or_default().push(face_indices);
    }
    Some(mesh_body(&vertices, &faces, 0, names, Some(&motion)))
}
