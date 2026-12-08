// SPDX-License-Identifier: AGPL-3.0-or-later
//! Model-space texture projections in the revision 530 cache.
use super::Mesh;
use crate::binary::Reader;
use anyhow::{ensure, Result};
use core::{
    array,
    f32::consts::{PI, TAU},
    iter,
};

/// Parameters of a cylindrical, cuboid, or spherical mapping.
#[derive(Clone, Copy)]
struct Projected {
    /// Coordinate projection family.
    kind: u8,
    /// Projection direction and tilt.
    axis: [i16; 3],
    /// Encoded physical scales.
    scale: [i16; 3],
    /// Rotation about the native up axis.
    rotation: u8,
    /// UV quarter-turn setting.
    turn: u8,
    /// Texture-space offsets.
    offsets: [i8; 3],
}

/// A texture mapping authored for one group of faces.
#[derive(Clone, Copy)]
enum Mapping {
    /// A model-space UV basis defined by three original vertices.
    Anchor([usize; 3]),
    /// A cache-authored spatial projection.
    Projection(Projected),
}

/// Read the interleaved mapping parameter streams at the end of a model.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "native map counts are bounded by a byte"
)]
fn mappings(mut tail: Reader<'_>, kinds: &[u8], count: usize) -> Result<Vec<Mapping>> {
    let complex = kinds.iter().filter(|&&kind| kind != 0).count();
    let mut anchors = Reader::new(tail.take((count - complex) * 6)?);
    let mut directions = Reader::new(tail.take(complex * 6)?);
    let mut scales = Reader::new(tail.take(complex * 6)?);
    let mut rotations = Reader::new(tail.take(complex)?);
    let mut turns = Reader::new(tail.take(complex)?);
    kinds
        .iter()
        .copied()
        .chain(iter::repeat(0))
        .take(count)
        .map(|kind| {
            if kind == 0 {
                return Ok(Mapping::Anchor(
                    [anchors.u16()?, anchors.u16()?, anchors.u16()?].map(usize::from),
                ));
            }
            ensure!(kind <= 3, "Invalid model texture projection {kind}");
            let axis =
                [directions.u16()?, directions.u16()?, directions.u16()?].map(u16::cast_signed);
            let scale = [scales.u16()?, scales.u16()?, scales.u16()?].map(u16::cast_signed);
            let rotation = rotations.u8()?;
            let turn = turns.u8()?;
            let offset = tail.u8()?.cast_signed();
            let offsets = if kind == 2 {
                [offset, tail.u8()?.cast_signed(), tail.u8()?.cast_signed()]
            } else {
                [offset, 0, 0]
            };
            Ok(Mapping::Projection(Projected {
                kind,
                axis,
                scale,
                rotation,
                turn,
                offsets,
            }))
        })
        .collect()
}

/// Dot product in native model coordinates.
#[allow(clippy::float_arithmetic, reason = "native texture projection")]
fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left.into_iter()
        .zip(right)
        .map(|(first, second)| first * second)
        .sum()
}

/// Difference between two native model positions.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "fixed native coordinate arrays"
)]
fn delta(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    array::from_fn(|axis| left[axis] - right[axis])
}

/// Construct the basis orienting a procedural projection.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::many_single_char_names,
    clippy::min_ident_chars,
    clippy::indexing_slicing,
    reason = "use the native tilt and yaw matrix order"
)]
fn orientation([axis_x, axis_y, axis_z]: [f32; 3], rotation: u8) -> [[f32; 3]; 3] {
    let yaw_angle = f32::from(rotation) * (TAU / 256.);
    let (sin, cos) = yaw_angle.sin_cos();
    let yaw = [[cos, 0., sin], [0., 1., 0.], [-sin, 0., cos]];
    let length = axis_x.hypot(axis_z);
    let tilt_cos = (axis_y / 32_767.).clamp(-1., 1.);
    if length == 0. && tilt_cos == 0. {
        return yaw;
    }
    let [x, z] = if length > 0. {
        [axis_x / length, -axis_z / length]
    } else {
        [0., 1.]
    };
    let tilt_sin = -(1. - tilt_cos * tilt_cos).sqrt();
    let complement = 1. - tilt_cos;
    let cross = x * z * complement;
    let columns = [
        [tilt_cos + z * z * complement, -x * tilt_sin, cross],
        [x * tilt_sin, tilt_cos, -z * tilt_sin],
        [cross, z * tilt_sin, tilt_cos + x * x * complement],
    ];
    yaw.map(|row| columns.map(|column| dot(row, column)))
}

/// Project all three vertices onto the cache's authored basis.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::indexing_slicing,
    clippy::min_ident_chars,
    reason = "apply native scale, projection family, and wrap rules"
)]
fn projected(mapping: &Projected, points: [[f32; 3]; 3], center: [f32; 3]) -> [[f32; 2]; 3] {
    let orientation = orientation(mapping.axis.map(f32::from), mapping.rotation);
    let [sx, sy, sz] = mapping.scale.map(i16::cast_unsigned).map(f32::from);
    let signed_x = f32::from(mapping.scale[0]) / 1024.;
    let (scale, wrap) = match mapping.kind {
        1 => (
            [
                if signed_x < 0. { -signed_x } else { 1. },
                64. / sy.max(1.),
                if signed_x > 0. { signed_x } else { 1. },
            ],
            sz / 1024.,
        ),
        2 => ([64. / sx.max(1.), 64. / sy.max(1.), 64. / sz.max(1.)], 0.),
        _ => (mapping.scale.map(|value| f32::from(value) / 1024.), 1.),
    };
    let transformed = points.map(|point| {
        let relative = delta(point, center);
        array::from_fn::<_, 3, _>(|axis| dot(orientation[axis], relative) * scale[axis])
    });
    let [ax, ay, az] = delta(points[1], points[0]);
    let [bx, by, bz] = delta(points[2], points[0]);
    let normal = [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx];
    let [nx, ny, nz] = orientation.map(|row| dot(row, normal));
    let [speed, offset_u, offset_v] = mapping.offsets.map(|value| f32::from(value) / 256.);
    let mut uv = transformed.map(|[x, y, z]| {
        let [u, v] = match mapping.kind {
            1 => [(x.atan2(z) / TAU + 0.5) * wrap, y + speed + 0.5],
            2 => {
                let [abs_x, abs_y, abs_z] = [nx.abs(), ny.abs(), nz.abs()];
                if abs_y > abs_x && abs_y > abs_z {
                    [
                        x + speed + 0.5,
                        if ny > 0. { -z } else { z } + offset_v + 0.5,
                    ]
                } else if abs_z > abs_x && abs_z > abs_y {
                    [
                        if nz > 0. { -x } else { x } + speed + 0.5,
                        offset_u + 0.5 - y,
                    ]
                } else {
                    [
                        if nx > 0. { z } else { -z } + offset_v + 0.5,
                        offset_u + 0.5 - y,
                    ]
                }
            }
            _ => [
                x.atan2(z) / TAU + 0.5,
                (y / x.hypot(y).hypot(z).max(0.0001)).clamp(-1., 1.).asin() / PI + speed + 0.5,
            ],
        };
        match mapping.turn {
            1 => [-v, u],
            2 => [-u, -v],
            3 => [v, -u],
            _ => [u, v],
        }
    });
    if wrap > 0. {
        let axis = usize::from(mapping.turn & 1);
        let anchor = uv[0][axis];
        let half_wrap = wrap * 0.5;
        for point in &mut uv[1..] {
            let offset = point[axis] - anchor;
            point[axis] += match (offset > half_wrap, offset < -half_wrap) {
                (true, _) => -wrap,
                (_, true) => wrap,
                _ => 0.,
            };
        }
    }
    uv
}

/// Resolve the UVs of one triangle attached to a simple three-vertex basis.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "solve the native UV basis"
)]
fn anchored(points: [[f32; 3]; 3], [origin, end_u, end_v]: [[f32; 3]; 3]) -> Option<[[f32; 2]; 3]> {
    let u_axis = delta(end_u, origin);
    let v_axis = delta(end_v, origin);
    let uu = dot(u_axis, u_axis);
    let uv = dot(u_axis, v_axis);
    let vv = dot(v_axis, v_axis);
    let determinant = uu * vv - uv.powi(2);
    (determinant.abs() > 0.001).then(|| {
        points.map(|point| {
            let offset = delta(point, origin);
            let du = dot(offset, u_axis);
            let dv = dot(offset, v_axis);
            [
                (du * vv - dv * uv) / determinant,
                (dv * uu - du * uv) / determinant,
            ]
        })
    })
}

/// Bake UVs against the bind mesh so they remain fixed when vertices animate.
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::integer_division,
    reason = "use validated native indices and round projection centers like the game"
)]
pub(super) fn bake(mesh: &mut Mesh, tail: Reader<'_>, kinds: &[u8], count: usize) -> Result<()> {
    let maps = mappings(tail, kinds, count)?;
    let mut bounds = vec![[[i32::MAX, i32::MIN]; 3]; count];
    for face in &mesh.faces {
        if let Some(slot) = face.mapping.and_then(|id| bounds.get_mut(usize::from(id))) {
            for index in face.indices {
                for (range, coordinate) in slot.iter_mut().zip(mesh.vertices[index]) {
                    range[0] = range[0].min(coordinate);
                    range[1] = range[1].max(coordinate);
                }
            }
        }
    }
    for face in &mut mesh.faces {
        let Some(id) = face.mapping.map(usize::from) else {
            continue;
        };
        let coordinates = |index: usize| mesh.vertices[index].map(|value| value as f32);
        let points = face.indices.map(coordinates);
        let uv = match maps.get(id).copied() {
            Some(Mapping::Anchor(indices))
                if indices.iter().all(|&index| index < mesh.vertices.len()) =>
            {
                anchored(points, indices.map(coordinates))
            }
            Some(Mapping::Projection(mapping)) => {
                let center = bounds[id].map(|[low, high]| {
                    (i64::from(low) + i64::from(high))
                        .checked_div(2)
                        .unwrap_or_default() as f32
                });
                Some(projected(&mapping, points, center))
            }
            _ => None,
        };
        face.uv = uv.filter(|corners| corners.iter().flatten().all(|value| value.is_finite()));
    }
    Ok(())
}
