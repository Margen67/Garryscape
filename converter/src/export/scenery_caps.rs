// SPDX-License-Identifier: AGPL-3.0-or-later
//! Close open horizontal model boundaries while preserving the visible side faces.
use crate::{
    region::{Triangle, Vertex},
    scenery::VisualCaps,
    terrain::normalize,
};
use core::array::from_fn;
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
fn triangulate(points: &[[f32; 3]], sign: f32) -> Vec<[usize; 3]> {
    let mut remaining: Vec<_> = (0..points.len()).collect();
    let mut result = Vec::new();
    let point = |index: usize| points[index];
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

/// Directed open edge and the adjacent material.
#[rustc_unchecked_type_alias]
type Edge = (Endpoint, Endpoint, usize);
/// Boundary vertices, first endpoint and its material.
#[rustc_unchecked_type_alias]
type Loop = (Vec<Endpoint>, Endpoint, usize);

/// At junctions, prefer the shortest perimeter through each directed boundary edge.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::type_complexity,
    reason = "trace mesh edges by index and geometric length"
)]
fn junction_loops(edges: &[Edge]) -> Vec<Loop> {
    let mut outgoing = BTreeMap::<_, Vec<usize>>::new();
    for (index, edge) in edges.iter().enumerate() {
        outgoing.entry(edge.0.key).or_default().push(index);
    }
    let distance = |(from, to, _): Edge| {
        from.vertex
            .pos
            .into_iter()
            .zip(to.vertex.pos)
            .map(|(start, end)| (end - start) * (end - start))
            .sum::<f32>()
            .sqrt()
    };
    let mut candidates = Vec::new();
    for (first_index, &(first, next, _)) in edges.iter().enumerate() {
        let mut queue = Vec::from([(0., next.key)]);
        let mut paths = BTreeMap::from([(next.key, (0., first_index))]);
        while let Some((cost, at)) = queue.pop() {
            if at == first.key {
                let mut cycle = vec![first_index];
                let mut vertex = at;
                while vertex != next.key {
                    let index = paths[&vertex].1;
                    cycle.push(index);
                    vertex = edges[index].0.key;
                }
                if cycle.len() >= 3 {
                    cycle[1..].reverse();
                    candidates.push((cost + distance(edges[first_index]), cycle));
                }
                break;
            }
            if let Some(next_edges) = outgoing.get(&at) {
                for &index in next_edges {
                    let end = edges[index].1.key;
                    let total = cost + distance(edges[index]);
                    if paths.get(&end).is_none_or(|previous| total < previous.0) {
                        let _previous = paths.insert(end, (total, index));
                        queue.push((total, end));
                    }
                }
                queue.sort_unstable_by(|left, right| right.0.total_cmp(&left.0));
            }
        }
    }
    candidates.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
    let mut used = BTreeSet::new();
    candidates
        .into_iter()
        .filter_map(|(_, cycle)| {
            if cycle.iter().any(|index| used.contains(index)) {
                return None;
            }
            used.extend(cycle.iter().copied());
            let (start, _, material) = edges[*cycle.first()?];
            Some((
                cycle.into_iter().map(|index| edges[index].0).collect(),
                start,
                material,
            ))
        })
        .collect()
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
    let planar = matches!(
        mode,
        VisualCaps::AboveBase | VisualCaps::Nonvertical | VisualCaps::All
    );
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
            if !planar && (from.vertex.pos[2] - to.vertex.pos[2]).abs() > 1. {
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
    let open_edges: Vec<_> = edges
        .into_values()
        .flatten()
        .filter(|edge| edge.0.key != edge.1.key)
        .collect();
    for &edge in &open_edges {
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
    let mut outlines = Vec::new();
    let junctions = planar && boundary.values().any(Option::is_none);
    for start in starts.into_iter().filter(|_| !junctions) {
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
        if outline.len() < 3 || (next.key != start && (planar || !on_module_edge)) {
            continue;
        }
        outlines.push((outline, first, material));
    }
    if junctions {
        outlines = junction_loops(&open_edges);
    }
    for (outline, first, material) in outlines {
        let height = first.vertex.pos[2];
        if !planar
            && (outline
                .iter()
                .any(|corner| (corner.vertex.pos[2] - height).abs() > 1.)
                || (mode == VisualCaps::Raised && height < bottom + 3.5)
                || (matches!(mode, VisualCaps::Upper | VisualCaps::Top)
                    && height < bottom.midpoint(top)))
        {
            continue;
        }
        if mode == VisualCaps::AboveBase
            && outline
                .iter()
                .all(|corner| corner.vertex.pos[2] <= bottom + 0.25)
        {
            continue;
        }
        let project = |point: [f32; 3], axis: usize| match axis {
            0 => [point[1], point[2], point[0]],
            1 => [point[2], point[0], point[1]],
            _ => point,
        };
        let areas: [f32; 3] = from_fn(|axis| {
            outline[1..]
                .array_windows::<2>()
                .map(|&[left, right]| {
                    cross(
                        project(first.vertex.pos, axis),
                        project(left.vertex.pos, axis),
                        project(right.vertex.pos, axis),
                    )
                })
                .sum()
        });
        let axis = if planar {
            [0, 1, 2]
                .into_iter()
                .max_by(|&left, &right| areas[left].abs().total_cmp(&areas[right].abs()))
                .unwrap_or(2)
        } else {
            2
        };
        let area = areas[axis];
        if area.abs() <= 1. || (!planar && (mode == VisualCaps::Top) != (area > 0.)) {
            continue;
        }
        let normal = if planar {
            normalize(areas)
        } else {
            [0., 0., area.signum()]
        };
        if planar
            && ((mode == VisualCaps::Nonvertical && normal[2].abs() <= 0.017_452_4)
                || outline.iter().any(|corner| {
                    let distance: f32 = (0..3)
                        .map(|i| (corner.vertex.pos[i] - first.vertex.pos[i]) * normal[i])
                        .sum();
                    distance.abs() > 0.5
                }))
        {
            continue;
        }
        let points: Vec<_> = outline
            .iter()
            .map(|corner| project(corner.vertex.pos, axis))
            .collect();
        for indices in triangulate(&points, area.signum()) {
            let vertices = indices.map(|index| {
                let mut vertex = outline[index].vertex;
                vertex.normal = normal;
                vertex.uv = if palette(material) {
                    first.vertex.uv
                } else {
                    [points[index][0] / 43.52, -points[index][1] / 43.52]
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
    if !planar && triangles.len() == original_count {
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
                    VisualCaps::AboveBase | VisualCaps::Nonvertical | VisualCaps::All => false,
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
