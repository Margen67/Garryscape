// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native revision 530 location sequences and their mesh poses.
use crate::{binary::Reader, cache::Cache, model::Mesh};
use anyhow::{bail, ensure, Result};
use core::{array, f64::consts::TAU};
use std::collections::{btree_map::Entry, BTreeMap};

/// The operations in a native animation base, in frame order.
struct Base(Vec<(u8, Vec<u8>)>);

/// One timed set of native model transforms.
struct Frame {
    /// Duration in client ticks.
    ticks: u16,
    /// Active transforms with their skin groups and arguments.
    transforms: Vec<(u8, Vec<u8>, [i32; 3])>,
}

/// The cache's default location sequence.
pub(crate) struct Sequence {
    /// Frames used by the idle sequence.
    frames: Vec<Frame>,
    /// Whether the idle sequence repeats.
    looping: bool,
}

/// Decode the animation base associated with a group of frames.
fn base(data: &[u8]) -> Result<Base> {
    let mut reader = Reader::new(data);
    let count = usize::from(reader.u8()?);
    let kinds = reader.take(count)?;
    let _: &[u8] = reader.take(count.saturating_mul(3))?;
    let widths = reader.take(count)?;
    let mut result = Vec::with_capacity(count);
    for (&kind, &width) in kinds.iter().zip(widths) {
        result.push((kind, reader.take(usize::from(width))?.to_vec()));
    }
    reader.finish()?;
    Ok(Base(result))
}

/// Decode a frame, restoring any pivot implied by the native format.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::default_numeric_fallback,
    reason = "three coordinate bits and validated animation-base indices"
)]
fn frame(
    data: &[u8],
    bases: &mut BTreeMap<u16, Base>,
    cache: &mut Cache,
    ticks: u16,
) -> Result<Frame> {
    let mut reader = Reader::new(data);
    let id = reader.u16()?;
    let base = match bases.entry(id) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => entry.insert(base(&cache.file(1, u32::from(id), 0)?)?),
    };
    let count = usize::from(reader.u8()?);
    let flags = reader.take(count)?;
    ensure!(count <= base.0.len(), "Animation frame exceeds its base");
    let mut pending_origin = None;
    let mut transforms = Vec::new();
    for (transform, bits) in base.0.iter().zip(flags.iter().copied()) {
        let (kind, groups) = (transform.0, &transform.1);
        if kind == 0 {
            pending_origin = Some(groups);
        }
        if bits == 0 {
            continue;
        }
        match kind {
            0 => pending_origin = None,
            1..=3 => {
                if let Some(origin) = pending_origin.take() {
                    transforms.push((0, origin.clone(), [0; 3]));
                }
            }
            _ => {}
        }
        let default = if kind == 3 { 128 } else { 0 };
        let mut values = [default; 3];
        for (axis, value) in values.iter_mut().enumerate() {
            if bits & (1 << axis) != 0 {
                *value = reader.signed_smart()?;
            }
            if kind == 2 {
                *value = ((*value & 255) << 3) | ((*value >> 8) & 7);
            }
        }
        transforms.push((kind, groups.clone(), values));
    }
    reader.finish()?;
    Ok(Frame { ticks, transforms })
}

impl Sequence {
    /// Read the sequence definition and its frame and base archives.
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "cache record sizes are bounded by u8 and u16"
    )]
    pub(crate) fn read(cache: &mut Cache, id: u16) -> Result<Self> {
        let native_id = u32::from(id);
        let data = cache.file(20, native_id >> 7, native_id & 127)?;
        let mut reader = Reader::new(&data);
        let mut references = Vec::new();
        let mut loop_count = None;
        loop {
            match reader.u8()? {
                0 => break,
                1 => {
                    let count = usize::from(reader.u16()?);
                    for _ in 0..count {
                        references.push((reader.u16()?, 0, 0));
                    }
                    for &mut (_, ref mut file, _) in &mut references {
                        *file = reader.u16()?;
                    }
                    for &mut (_, _, ref mut group) in &mut references {
                        *group = reader.u16()?;
                    }
                }
                2 => loop_count = Some(usize::from(reader.u16()?)),
                3 => {
                    let count = usize::from(reader.u8()?);
                    let _: &[u8] = reader.take(count)?;
                }
                4 | 14..=16 => {}
                5 | 8..=11 => {
                    let _: u8 = reader.u8()?;
                }
                6 | 7 => {
                    let _: u16 = reader.u16()?;
                }
                12 => {
                    let count = usize::from(reader.u8()?);
                    let _: &[u8] = reader.take(count * 4)?;
                }
                13 => {
                    for _ in 0..reader.u16()? {
                        let count = usize::from(reader.u8()?);
                        if count != 0 {
                            let _: &[u8] = reader.take(3 + (count - 1) * 2)?;
                        }
                    }
                }
                code => bail!("Unknown sequence opcode {code} for {id}"),
            }
        }
        reader.finish()?;
        let repeat = loop_count.filter(|&count| count != 0 && count <= references.len());
        let start = repeat.map_or(0, |count| references.len().saturating_sub(count));
        let mut bases = BTreeMap::new();
        let frames = references
            .into_iter()
            .skip(start)
            .map(|(ticks, file, group)| {
                let bytes = cache.file(0, u32::from(group), u32::from(file))?;
                frame(&bytes, &mut bases, cache, ticks.max(1))
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(!frames.is_empty(), "Sequence {id} has no frames");
        Ok(Self {
            frames,
            looping: repeat.is_some(),
        })
    }

    /// Bake the native sequence into timed poses of this model.
    #[allow(
        clippy::float_arithmetic,
        clippy::as_conversions,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "sample fixed-point model vertices on the native 50 Hz clock"
    )]
    pub(crate) fn poses(&self, mesh: &Mesh, smooth: bool) -> (bool, Vec<(u16, Mesh)>) {
        let poses: Vec<_> = self
            .frames
            .iter()
            .map(|frame| (frame.ticks, pose(mesh, frame)))
            .collect();
        if !smooth {
            return (self.looping, poses);
        }
        let mut samples = Vec::new();
        for (index, entry) in poses.iter().enumerate() {
            let (ticks, current) = (entry.0, &entry.1);
            let next = poses
                .get(index.saturating_add(1))
                .or_else(|| self.looping.then(|| poses.first()).flatten());
            let Some(next_pose) = next.map(|sample| &sample.1) else {
                samples.push((ticks, current.clone()));
                break;
            };
            for tick in 0..ticks {
                let mut sample = current.clone();
                let fraction = f64::from(tick) / f64::from(ticks);
                for (point, target) in sample.vertices.iter_mut().zip(&next_pose.vertices) {
                    for (coord, &dest) in point.iter_mut().zip(target) {
                        let start = f64::from(*coord);
                        *coord = (f64::from(dest) - start).mul_add(fraction, start).round() as i32;
                    }
                }
                samples.push((1, sample));
            }
        }
        (self.looping, samples)
    }
}

/// Evaluate a single native frame against the bind geometry.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::default_numeric_fallback,
    reason = "replicate native fixed-point animation and packed HSL transforms"
)]
fn pose(mesh: &Mesh, frame: &Frame) -> Mesh {
    let mut result = mesh.clone();
    let mut pivot = [0_i64; 3];
    for transform in &frame.transforms {
        let (kind, groups, values) = (transform.0, &transform.1, transform.2);
        let delta = values.map(i64::from);
        if kind == 0 {
            let (sum, count) = result
                .vertices
                .iter()
                .zip(&result.vertex_groups)
                .filter(|entry| groups.contains(entry.1))
                .fold(([0_i64; 3], 0_i64), |(sum, count), (point, _)| {
                    (
                        array::from_fn(|axis| sum[axis] + i64::from(point[axis])),
                        count + 1,
                    )
                });
            pivot = array::from_fn(|axis| {
                delta[axis] + sum[axis].checked_div(count).unwrap_or_default()
            });
        } else if matches!(kind, 1..=3) {
            let mut rotations = Vec::new();
            if kind == 2 {
                for (angle, axes, sign) in [
                    (values[2], [0, 1], -1),
                    (values[0], [1, 2], 1),
                    (values[1], [2, 0], 1),
                ] {
                    if angle != 0 {
                        let (sin, cos) = (f64::from(angle) * TAU / 2048.).sin_cos();
                        rotations.push((axes, (sin * 65536.) as i64 * sign, (cos * 65536.) as i64));
                    }
                }
            }
            for (point, group) in result.vertices.iter_mut().zip(&result.vertex_groups) {
                if !groups.contains(group) {
                    continue;
                }
                let mut relative =
                    array::from_fn::<_, 3, _>(|axis| i64::from(point[axis]) - pivot[axis]);
                match kind {
                    1 => {
                        for (axis, value) in relative.iter_mut().enumerate() {
                            *value += delta[axis];
                        }
                    }
                    2 => {
                        for &([axis_a, axis_b], sin, cos) in &rotations {
                            let (first, second) = (relative[axis_a], relative[axis_b]);
                            relative[axis_a] = (first * cos - second * sin + 32767) >> 16;
                            relative[axis_b] = (second * cos + first * sin + 32767) >> 16;
                        }
                    }
                    3 => {
                        for (axis, value) in relative.iter_mut().enumerate() {
                            *value = (*value * delta[axis]).checked_div(128).unwrap_or_default();
                        }
                    }
                    _ => {}
                }
                *point = array::from_fn(|axis| (relative[axis] + pivot[axis]) as i32);
            }
        } else if matches!(kind, 5 | 7) {
            for face in &mut result.faces {
                if !face.skin.is_some_and(|skin| groups.contains(&skin)) {
                    continue;
                }
                if kind == 5 {
                    face.transparency =
                        (i32::from(face.transparency) + values[0] * 8).clamp(0, 255) as u8;
                } else {
                    let hue = ((i32::from(face.color >> 10) + values[0]) & 63) as u16;
                    let saturation =
                        (i32::from((face.color >> 7) & 7) + values[1]).clamp(0, 7) as u16;
                    let lightness = (i32::from(face.color & 127) + values[2]).clamp(0, 127) as u16;
                    face.color = (hue << 10) | (saturation << 7) | lightness;
                }
            }
        } else {
            // The remaining channels do not change mesh vertices or materials.
        }
    }
    result
}
