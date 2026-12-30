// SPDX-License-Identifier: AGPL-3.0-or-later
//! Surface noise from the RT4 client's `RidgedNoiseTexture` and `PerlinNoiseGenerator`.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    clippy::integer_division_remainder_used,
    clippy::modulo_arithmetic,
    clippy::default_numeric_fallback,
    reason = "bounded coordinates and native fixed-point truncation"
)]

use super::{collision::compiled_position, physics};
use crate::region::{RegionMesh, Triangle};
use core::array::from_fn;
use serde::Serialize;
use std::collections::BTreeMap;

/// One convex, vertically extruded water surface patch in Source coordinates.
#[derive(Serialize)]
pub(super) struct Volume {
    /// Horizontal footprint and flat top in Source coordinates.
    surface: Vec<[f32; 3]>,
    /// Whole-unit bottom, just below the local bed.
    bottom: f32,
    /// Waterleveler contents type.
    liquid: &'static str,
}

/// The source tile containing the triangle's interior.
#[allow(
    clippy::float_arithmetic,
    reason = "terrain tile coordinates are in scaled Source units"
)]
fn tile(triangle: &Triangle, size: f32) -> [i32; 2] {
    [0, 1].map(|axis| {
        let sum = triangle
            .vertices
            .iter()
            .map(|vertex| vertex.pos[axis])
            .sum::<f32>();
        (sum / (3. * size)).floor() as i32
    })
}

/// Flatten shoreline triangles into the lowest adjacent pool. Distinct flat
/// pools keep their native elevations, even on opposite sides of a slope.
fn pool_levels(triangles: &[Triangle]) -> Vec<f32> {
    let key = |position: [f32; 3]| {
        position.map(|value| {
            let bits = value.to_bits();
            if bits == (-0.0_f32).to_bits() {
                0
            } else {
                bits
            }
        })
    };
    let mut neighbors = BTreeMap::<[u32; 3], Vec<usize>>::new();
    let mut levels = Vec::with_capacity(triangles.len());
    let mut seeds = Vec::with_capacity(triangles.len());
    for (index, triangle) in triangles.iter().enumerate() {
        let heights = triangle.vertices.map(|vertex| vertex.pos[2]);
        let minimum = heights.into_iter().fold(f32::INFINITY, f32::min);
        let flat = heights.map(f32::to_bits) == [minimum.to_bits(); 3];
        levels.push(flat.then_some(minimum));
        seeds.push((index, flat, minimum));
        for vertex in triangle.vertices {
            neighbors.entry(key(vertex.pos)).or_default().push(index);
        }
    }
    seeds.sort_unstable_by(|left, right| right.1.cmp(&left.1).then(left.2.total_cmp(&right.2)));
    for (index, flat, level) in seeds {
        if !flat && levels[index].is_some() {
            continue;
        }
        levels[index] = Some(level);
        let mut pending = vec![index];
        while let Some(current) = pending.pop() {
            for vertex in triangles[current].vertices {
                for &other in &neighbors[&key(vertex.pos)] {
                    if levels[other].is_none()
                        && triangles[other]
                            .vertices
                            .iter()
                            .all(|point| point.pos[2] >= level)
                    {
                        levels[other] = Some(level);
                        pending.push(other);
                    }
                }
            }
        }
    }
    levels.into_iter().map(Option::unwrap_or_default).collect()
}

/// Turn in the horizontal plane.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "symmetric projected orientation"
)]
fn cross([ax, ay, _]: [f64; 3], [bx, by, _]: [f64; 3], [cx, cy, _]: [f64; 3]) -> f64 {
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

/// Pairs of adjacent corners, including the closing edge.
fn edges(points: &[[f64; 3]]) -> impl Iterator<Item = ([f64; 3], [f64; 3])> + '_ {
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
}

/// Axis-aligned bounds of the water at a single elevation.
fn rectangle(triangles: &[Triangle], top: f32) -> [[f32; 3]; 4] {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for vertex in triangles.iter().flat_map(|face| face.vertices) {
        for (axis, value) in vertex.pos.into_iter().take(2).enumerate() {
            min[axis] = min[axis].min(value);
            max[axis] = max[axis].max(value);
        }
    }
    [
        [min[0], min[1], top],
        [max[0], min[1], top],
        [max[0], max[1], top],
        [min[0], max[1], top],
    ]
}

/// Find the smallest convex footprint enclosing a pool at one elevation.
fn outline(triangles: &[Triangle]) -> Vec<[f32; 3]> {
    let mut points: Vec<_> = triangles
        .iter()
        .flat_map(|face| face.vertices.map(|vertex| vertex.pos))
        .collect();
    points.sort_unstable_by(|left, right| {
        left[0]
            .total_cmp(&right[0])
            .then(left[1].total_cmp(&right[1]))
    });
    points.dedup();
    let mut lower = Vec::<[f32; 3]>::new();
    let mut upper = Vec::new();
    for (chain, order) in [(&mut lower, false), (&mut upper, true)] {
        for index in 0..points.len() {
            let point = if order {
                points[points.len().saturating_sub(index.saturating_add(1))]
            } else {
                points[index]
            };
            while let &[.., first, second] = chain.as_slice() {
                if cross(
                    first.map(f64::from),
                    second.map(f64::from),
                    point.map(f64::from),
                ) > 0.000_01
                {
                    break;
                }
                let _: Option<[f32; 3]> = chain.pop();
            }
            chain.push(point);
        }
        let _: Option<[f32; 3]> = chain.pop();
    }
    lower.extend(upper);
    lower
}

/// Keep the portion of a terrain polygon on the inside of a clipping plane.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "interpolate vertices at clip planes"
)]
fn clip(points: &[[f64; 3]], distance: impl Fn([f64; 3]) -> f64) -> Vec<[f64; 3]> {
    let mut clipped = Vec::new();
    for (start, end) in edges(points) {
        let from = distance(start);
        let to = distance(end);
        if (from >= 0.) != (to >= 0.) {
            let fraction = from / (from - to);
            clipped.push(from_fn(|axis| {
                start[axis] + fraction * (end[axis] - start[axis])
            }));
        }
        if to >= 0. {
            clipped.push(end);
        }
    }
    clipped
}

/// A hull may pass under higher land. Reject it if it actually covers any
/// dry terrain surface at water depth.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "clip terrain to the volume and measure its projected area"
)]
fn covers_dry_floor(outline: &[[f32; 3]], bottom: f32, top: f32, baked: &RegionMesh) -> bool {
    let boundary: Vec<_> = outline.iter().map(|point| point.map(f64::from)).collect();
    let lower = f64::from(bottom);
    let upper = f64::from(top) - 0.01;
    baked
        .triangles
        .iter()
        .filter(|face| !face.water && !face.underwater)
        .any(|face| {
            let points = face.vertices.map(|vertex| vertex.pos.map(f64::from));
            if points.iter().all(|point| point[2] > upper)
                || points.iter().all(|point| point[2] < lower)
            {
                return false;
            }
            let mut clipped = clip(&clip(&points, |point| point[2] - lower), |point| {
                upper - point[2]
            });
            for (start, end) in edges(&boundary) {
                clipped = clip(&clipped, |point| cross(start, end, point));
                if clipped.len() < 3 {
                    return false;
                }
            }
            let area = edges(&clipped)
                .map(|(left, right)| left[0] * right[1] - left[1] * right[0])
                .sum::<f64>();
            area.abs() > 0.02
        })
}

/// Use a rectangle wherever the water can extend under land without flooding
/// dry floors. Try the shoreline's convex hull before partitioning it.
#[allow(
    clippy::float_arithmetic,
    reason = "derive local depths and whole-unit bottoms from scaled terrain heights"
)]
pub(super) fn volumes(baked: &RegionMesh) -> Vec<Volume> {
    let size = 64. * baked.scale;
    let mut beds = BTreeMap::<[i32; 2], f32>::new();
    for triangle in baked
        .triangles
        .iter()
        .filter(|triangle| triangle.underwater)
    {
        let lowest = triangle
            .vertices
            .into_iter()
            .map(|vertex| vertex.pos[2])
            .fold(f32::INFINITY, f32::min);
        let _: &mut f32 = beds
            .entry(tile(triangle, size))
            .and_modify(|height| *height = height.min(lowest))
            .or_insert(lowest);
    }
    let mut volumes = Vec::new();
    for liquid in ["water", "slime"] {
        let triangles = baked
            .triangles
            .iter()
            .filter(|face| {
                face.water
                    && baked
                        .materials
                        .get(face.material)
                        .and_then(|surface| surface.liquid)
                        == Some(liquid)
            })
            .cloned()
            .collect();
        volumes.extend(liquid_volumes(baked, &beds, triangles, liquid));
    }
    volumes
}

/// Group only surfaces of the same liquid by shoreline and height.
#[allow(
    clippy::float_arithmetic,
    reason = "preserve the terrain elevation and whole-unit depth"
)]
fn liquid_volumes(
    baked: &RegionMesh,
    beds: &BTreeMap<[i32; 2], f32>,
    triangles: Vec<Triangle>,
    liquid: &'static str,
) -> Vec<Volume> {
    let size = 64. * baked.scale;
    let levels = pool_levels(&triangles);
    let mut pools = BTreeMap::<u32, Vec<Triangle>>::new();
    for (mut triangle, level) in triangles.into_iter().zip(levels) {
        for vertex in &mut triangle.vertices {
            vertex.pos[2] = level;
        }
        pools.entry(level.to_bits()).or_default().push(triangle);
    }
    let mut volumes = Vec::new();
    for (level, pool_faces) in pools {
        let top = f32::from_bits(level);
        let lowest = |triangle: &Triangle| {
            beds.get(&tile(triangle, size))
                .copied()
                .unwrap_or(top)
                .min(top)
        };
        let bottom = (pool_faces.iter().map(lowest).fold(top, f32::min) - 1.).floor();
        let bounds = rectangle(&pool_faces, top);
        if bounds[0][0] < bounds[2][0]
            && bounds[0][1] < bounds[2][1]
            && !covers_dry_floor(&bounds, bottom, top, baked)
        {
            volumes.push(Volume {
                surface: bounds.into_iter().map(compiled_position).collect(),
                bottom,
                liquid,
            });
            continue;
        }
        let hull = outline(&pool_faces);
        if (3..=126).contains(&hull.len()) && !covers_dry_floor(&hull, bottom, top, baked) {
            volumes.push(Volume {
                surface: hull.into_iter().map(compiled_position).collect(),
                bottom,
                liquid,
            });
        } else {
            let mut depth_groups = BTreeMap::<u32, Vec<Triangle>>::new();
            for triangle in pool_faces {
                let depth = (lowest(&triangle) - 1.).floor();
                depth_groups
                    .entry(depth.to_bits())
                    .or_default()
                    .push(triangle);
            }
            for (depth, group) in depth_groups {
                volumes.extend(physics::patches(&group).into_iter().map(|patch| Volume {
                    surface: patch.into_iter().map(compiled_position).collect(),
                    bottom: f32::from_bits(depth),
                    liquid,
                }));
            }
        }
    }
    volumes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::Atlas;
    use crate::region::{Surface, Vertex};

    #[test]
    fn prefers_a_rectangle_unless_it_floods_dry_ground() {
        let face = |points: [[f32; 3]; 3], water| Triangle {
            vertices: points.map(|pos| Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0., 0.],
            }),
            material: usize::from(!water),
            water,
            underwater: false,
            overhead: false,
        };
        let dry = |height| {
            face(
                [[8., 8., height], [10., 8., height], [8., 10., height]],
                false,
            )
        };
        let water = Surface {
            tint: [1.; 4],
            texture: 669,
            water: true,
            liquid: Some("water"),
            water_color: Some([0.; 3]),
            scale: 128.,
        };
        let mut mesh = RegionMesh {
            triangles: vec![
                face([[0., 0., 2.], [10., 0., 2.], [0., 10., 2.]], true),
                dry(2.),
            ],
            scale: 1.,
            atlas: Atlas::default(),
            images: BTreeMap::new(),
            tiles: 0,
            bounds: [[0.; 3]; 2],
            plane_triangles: [0; 4],
            underwater_triangles: 0,
            materials: vec![
                water.clone(),
                Surface {
                    texture: -1,
                    water: false,
                    liquid: None,
                    water_color: None,
                    ..water
                },
            ],
        };
        let rectangle = volumes(&mesh);
        assert_eq!(rectangle.len(), 1);
        assert_eq!(rectangle[0].surface.len(), 4);
        mesh.triangles.push(dry(1.5));
        let triangle = volumes(&mesh);
        assert_eq!(triangle.len(), 1);
        assert_eq!(triangle[0].surface.len(), 3);
    }
}
