// SPDX-License-Identifier: AGPL-3.0-or-later
//! Close open horizontal model boundaries while preserving the visible side faces.
use crate::{
    region::{Triangle, Vertex},
    scenery::VisualCaps,
};
use std::collections::{BTreeMap, BTreeSet};

/// A position-welded endpoint and its original rendering data.
#[derive(Clone, Copy)]
struct Endpoint {
    /// Vertex position keyed by exact coordinates, with zero normalized.
    key: [u32; 3],
    /// Original position and material coordinates.
    vertex: Vertex,
}

impl From<Vertex> for Endpoint {
    fn from(vertex: Vertex) -> Self {
        Self {
            key: vertex
                .pos
                .map(|value| if value.abs() > 0. { value.to_bits() } else { 0 }),
            vertex,
        }
    }
}

/// The projected signed area of two edges meeting at a point.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "orientation of native mesh boundaries"
)]
fn cross([ax, ay, _]: [f32; 3], [bx, by, _]: [f32; 3], [cx, cy, _]: [f32; 3]) -> f32 {
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

/// Ear-clip a simple outline. Return no triangles for ambiguous outlines.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "cyclic indices and signed polygon areas are bounded by the input mesh"
)]
fn triangulate(outline: &[Endpoint], sign: f32) -> Vec<[usize; 3]> {
    let mut remaining: Vec<_> = (0..outline.len()).collect();
    let mut result = Vec::new();
    let point = |index: usize| outline[index].vertex.pos;
    let previous = |index: usize, count: usize| index.checked_sub(1).unwrap_or(count - 1);
    let next = |index: usize, count: usize| if index + 1 == count { 0 } else { index + 1 };
    while remaining.len() > 2 {
        let Some(index) = (0..remaining.len()).find(|&middle| {
            let count = remaining.len();
            let first = remaining[previous(middle, count)];
            let center = remaining[middle];
            let last = remaining[next(middle, count)];
            let [corner_a, corner_b, corner_c] = [first, center, last].map(point);
            sign * cross(corner_a, corner_b, corner_c) > 0.0001_f32
                && !remaining.iter().any(|&other| {
                    if [first, center, last].contains(&other) {
                        return false;
                    }
                    let tested = point(other);
                    [
                        cross(corner_a, corner_b, tested),
                        cross(corner_b, corner_c, tested),
                        cross(corner_c, corner_a, tested),
                    ]
                    .iter()
                    .all(|&edge| sign * edge >= 0.)
                })
        }) else {
            return Vec::new();
        };
        let count = remaining.len();
        result.push([
            remaining[previous(index, count)],
            remaining[index],
            remaining[next(index, count)],
        ]);
        let _corner = remaining.remove(index);
    }
    result
}

/// Append shallow planar caps with outward winding and a neighboring material.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::type_complexity,
    clippy::too_many_lines,
    reason = "weld exact vertex positions and triangulate the validated boundary loops"
)]
pub(super) fn close(
    triangles: &mut Vec<Triangle>,
    mode: VisualCaps,
    palette: impl Fn(usize) -> bool,
) {
    let mut edges = BTreeMap::<[[u32; 3]; 2], Option<(Endpoint, Endpoint, usize)>>::new();
    let (mut bottom, mut top) = (f32::INFINITY, f32::NEG_INFINITY);
    let original_count = triangles.len();
    let mut sides = [[f32::INFINITY, f32::NEG_INFINITY]; 2];
    for triangle in triangles.iter() {
        let [first, second, third] = triangle.vertices.map(Endpoint::from);
        for [from, to] in [[first, second], [second, third], [third, first]] {
            for (bounds, coord) in sides.iter_mut().zip(from.vertex.pos) {
                bounds[0] = bounds[0].min(coord);
                bounds[1] = bounds[1].max(coord);
            }
            bottom = bottom.min(from.vertex.pos[2]);
            top = top.max(from.vertex.pos[2]);
            if (from.vertex.pos[2] - to.vertex.pos[2]).abs() > 1. {
                continue;
            }
            let mut key = [from.key, to.key];
            key.sort_unstable();
            let _edge = edges
                .entry(key)
                .and_modify(|entry| *entry = None)
                .or_insert(Some((to, from, triangle.material)));
        }
    }
    let mut boundary = BTreeMap::<[u32; 3], Option<(Endpoint, Endpoint, usize)>>::new();
    let mut incoming = BTreeSet::new();
    for edge in edges.into_values().flatten() {
        let _end = incoming.insert(edge.1.key);
        let _edge = boundary
            .entry(edge.0.key)
            .and_modify(|option| *option = None)
            .or_insert(Some(edge));
    }
    // Trace open outlines from their endpoints before consuming closed loops.
    let starts: Vec<_> = boundary
        .keys()
        .copied()
        .filter(|key| !incoming.contains(key))
        .chain(
            boundary
                .keys()
                .copied()
                .filter(|key| incoming.contains(key)),
        )
        .collect();
    for start in starts {
        let edge = boundary.remove(&start).flatten();
        let Some((first, mut next, material)) = edge else {
            continue;
        };
        let mut outline = vec![first];
        while next.key != start {
            outline.push(next);
            let Some(Some(successor)) = boundary.remove(&next.key) else {
                break;
            };
            next = successor.1;
        }
        let on_module_edge = sides.iter().enumerate().any(|(axis, bounds)| {
            bounds.iter().any(|&side| {
                (first.vertex.pos[axis] - side).abs() < 0.1
                    && (next.vertex.pos[axis] - side).abs() < 0.1
            })
        });
        if outline.len() < 3 || (next.key != start && !on_module_edge) {
            continue;
        }
        let height = first.vertex.pos[2];
        if outline
            .iter()
            .any(|corner| (corner.vertex.pos[2] - height).abs() > 1.)
            || (mode == VisualCaps::Raised && height < bottom + 3.5)
            || (matches!(mode, VisualCaps::Upper | VisualCaps::Top)
                && height < bottom.midpoint(top))
        {
            continue;
        }
        let area: f32 = outline[1..]
            .array_windows::<2>()
            .map(|&[left, right]| cross(first.vertex.pos, left.vertex.pos, right.vertex.pos))
            .sum();
        let up = mode == VisualCaps::Top;
        if (up && area <= 1.) || (!up && area >= -1.) {
            continue;
        }
        let normal = [0., 0., area.signum()];
        for indices in triangulate(&outline, area.signum()) {
            let vertices = indices.map(|index| {
                let mut vertex = outline[index].vertex;
                vertex.normal = normal;
                vertex.uv = if palette(material) {
                    first.vertex.uv
                } else {
                    [vertex.pos[0] / 43.52, -vertex.pos[1] / 43.52]
                };
                vertex
            });
            triangles.push(Triangle {
                vertices,
                water: false,
                material,
                underwater: false,
                overhead: false,
            });
        }
    }
    if triangles.len() == original_count {
        back_horizontal_faces(triangles, mode, bottom, top);
    }
}

/// Back a single-sided horizontal surface when the model has no closed seam.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "compare model elevations and face normals"
)]
fn back_horizontal_faces(triangles: &mut Vec<Triangle>, mode: VisualCaps, bottom: f32, top: f32) {
    let up = mode == VisualCaps::Top;
    let perimeter = |triangle: &Triangle| {
        let mut points = triangle.vertices.map(|vertex| Endpoint::from(vertex).key);
        points.sort_unstable();
        points
    };
    let backed: BTreeSet<_> = triangles
        .iter()
        .filter(|face| {
            if up {
                face.vertices[0].normal[2] > 0.8
            } else {
                face.vertices[0].normal[2] < -0.8
            }
        })
        .map(perimeter)
        .collect();
    let extra: Vec<_> = triangles
        .iter()
        .filter(|face| {
            let normal = face.vertices[0].normal[2];
            let exposed = if up { normal < -0.8 } else { normal > 0.8 };
            exposed
                && !backed.contains(&perimeter(face))
                && face.vertices.iter().all(|vertex| match mode {
                    VisualCaps::Bottom => true,
                    VisualCaps::Raised => vertex.pos[2] > bottom + 3.5,
                    VisualCaps::Upper | VisualCaps::Top => vertex.pos[2] >= bottom.midpoint(top),
                })
        })
        .map(|face| {
            let mut reverse = face.clone();
            reverse.vertices.swap(1, 2);
            for vertex in &mut reverse.vertices {
                vertex.normal = vertex.normal.map(|component| -component);
            }
            reverse
        })
        .collect();
    triangles.extend(extra);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(
        clippy::indexing_slicing,
        reason = "the fixture uses eight validated cuboid vertices"
    )]
    fn fills_a_missing_bottom_and_preserves_a_grounded_opening_when_requested() {
        let positions: [[f32; 3]; 8] = [
            [0., 0., 0.],
            [16., 0., 0.],
            [16., 16., 0.],
            [0., 16., 0.],
            [0., 0., 8.],
            [16., 0., 8.],
            [16., 16., 8.],
            [0., 16., 8.],
        ];
        let faces: [[usize; 3]; 10] = [
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
            [4, 5, 6],
            [4, 6, 7],
        ];
        let mut mesh: Vec<_> = faces
            .into_iter()
            .map(|face| Triangle {
                vertices: face.map(|index| Vertex {
                    pos: positions[index],
                    normal: [1., 0., 0.],
                    uv: [0., 0.],
                }),
                material: 0,
                water: false,
                underwater: false,
                overhead: false,
            })
            .collect();
        let mut grounded = mesh.clone();
        close(&mut mesh, VisualCaps::Bottom, |_| false);
        close(&mut grounded, VisualCaps::Raised, |_| false);
        assert_eq!(mesh.len(), 12);
        assert_eq!(grounded.len(), 10);
        assert!(mesh[10..]
            .iter()
            .all(|face| face.vertices[0].normal[2].is_sign_negative()));
    }
}
