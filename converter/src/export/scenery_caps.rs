// SPDX-License-Identifier: AGPL-3.0-or-later
//! Close open horizontal model boundaries while preserving the visible side faces.
use crate::{
    region::{Triangle, Vertex},
    scenery::VisualCaps,
    terrain::normalize,
};
use core::{array::from_fn, ops::Range};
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

/// Cap each planar rim by filling between alternating crossings and preserving holes.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "interpolate the native boundary edges between scan rows"
)]
fn fill_horizontal_rings(
    triangles: &mut Vec<Triangle>,
    outlines: Vec<Loop>,
    palette: impl Fn(usize) -> bool,
) {
    let mut levels = BTreeMap::<_, Vec<Loop>>::new();
    for entry in outlines {
        let height = entry.1.vertex.pos[2];
        if entry
            .0
            .iter()
            .all(|corner| (corner.vertex.pos[2] - height).abs() < 0.01)
        {
            levels.entry(height.to_bits()).or_default().push(entry);
        }
    }
    for (height_bits, rings) in levels {
        let height = f32::from_bits(height_bits);
        let mut rows = Vec::new();
        let mut edges = Vec::new();
        for (ring, _, material) in rings {
            for (from, to) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                let start = from.vertex.pos;
                let end = to.vertex.pos;
                rows.push(start[1]);
                if (end[1] - start[1]).abs() > 0.0001 {
                    let [low, high] = if start[1] < end[1] {
                        [start, end]
                    } else {
                        [end, start]
                    };
                    edges.push((low, high, material, from.vertex.uv));
                }
            }
        }
        rows.sort_unstable_by(f32::total_cmp);
        rows.dedup_by(|left, right| (*left - *right).abs() < 0.0001);
        for &[low, high] in rows.array_windows::<2>() {
            let mid = low.midpoint(high);
            let x_at = |start: [f32; 3], end: [f32; 3], row: f32| {
                start[0] + (end[0] - start[0]) * (row - start[1]) / (end[1] - start[1])
            };
            let mut crossings: Vec<_> = edges
                .iter()
                .filter(|edge| mid > edge.0[1] && mid < edge.1[1])
                .map(|&(start, end, material, uv)| {
                    (
                        x_at(start, end, mid),
                        x_at(start, end, low),
                        x_at(start, end, high),
                        material,
                        uv,
                    )
                })
                .collect();
            crossings.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
            let (pairs, unmatched) = crossings.as_chunks::<2>();
            if !unmatched.is_empty() {
                continue;
            }
            for &[left, right] in pairs {
                let bottom_left = [left.1, low, height];
                let top_left = [left.2, high, height];
                let bottom_right = [right.1, low, height];
                let top_right = [right.2, high, height];
                for points in [
                    [bottom_left, top_left, top_right],
                    [bottom_left, top_right, bottom_right],
                ] {
                    if cross(points[0], points[1], points[2]) >= -0.0001 {
                        continue;
                    }
                    let material = left.3;
                    triangles.push(Triangle {
                        vertices: points.map(|pos| Vertex {
                            pos,
                            normal: [0., 0., -1.],
                            uv: if palette(material) {
                                left.4
                            } else {
                                [pos[0] / 43.52, -pos[1] / 43.52]
                            },
                        }),
                        material,
                        water: false,
                        underwater: false,
                        overhead: false,
                    });
                }
            }
        }
    }
}

/// Separate a boundary that bends from an axis-aligned wall into another surface.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::integer_division_remainder_used,
    reason = "find the longest contiguous flat run in a cyclic boundary"
)]
fn split_folded_outline(outline: &[Endpoint]) -> Option<[Vec<Endpoint>; 2]> {
    let count = outline.len();
    let mut longest = None;
    for start in 0..count {
        for axis in 0..3 {
            let level = outline[start].vertex.pos[axis];
            let at_level = |offset: usize| {
                (outline[(start + offset) % count].vertex.pos[axis] - level).abs() < 0.01
            };
            if at_level(count - 1) {
                continue;
            }
            let length = (1..count).take_while(|&offset| at_level(offset)).count() + 1;
            if (4..count).contains(&length) && longest.is_none_or(|(_, best)| length > best) {
                longest = Some((start, length));
            }
        }
    }
    let (start, length) = longest?;
    let points = |offsets: Range<usize>| {
        offsets
            .map(|offset| outline[(start + offset) % count])
            .collect()
    };
    Some([points(0..length), points(length - 1..count + 1)])
}

/// Match a long boundary edge against shorter edges along the same straight segment.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "test and order junctions along directed boundary segments"
)]
fn match_segmented_edges(edges: &[Edge]) -> Vec<Edge> {
    let points: BTreeMap<_, _> = edges
        .iter()
        .flat_map(|&(first, last, _)| [(first.key, first), (last.key, last)])
        .collect();
    let mut segments = BTreeMap::<_, Edge>::new();
    for &(first, last, material) in edges {
        let origin = glam::Vec3::from_array(first.vertex.pos);
        let delta = glam::Vec3::from_array(last.vertex.pos) - origin;
        let length_squared = delta.length_squared();
        let mut splits: Vec<_> = points
            .values()
            .filter_map(|&point| {
                let vector = glam::Vec3::from_array(point.vertex.pos) - origin;
                let fraction = vector.dot(delta) / length_squared;
                (fraction > 0.0001
                    && fraction < 0.9999
                    && (vector - delta * fraction).length_squared() < 0.000_004)
                    .then_some((fraction, point))
            })
            .collect();
        splits.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
        let mut from = first;
        for to in splits.into_iter().map(|(_, point)| point).chain([last]) {
            if segments.remove(&(to.key, from.key)).is_none() {
                let _previous = segments.insert((from.key, to.key), (from, to, material));
            }
            from = to;
        }
    }
    segments.into_values().collect()
}

/// Find open edges with their cap winding, plus the bounds of the original vertices.
#[allow(
    clippy::float_arithmetic,
    reason = "test the slope of edges for levels-only capping"
)]
fn weld_boundary(triangles: &[Triangle], slopes: bool) -> (Vec<Edge>, glam::Vec3, glam::Vec3) {
    let mut welded = BTreeMap::new();
    let mut low = glam::Vec3::splat(f32::INFINITY);
    let mut high = glam::Vec3::splat(f32::NEG_INFINITY);
    for face in triangles {
        let [one, two, three] = face.vertices.map(Endpoint::from);
        for [first, last] in [[one, two], [two, three], [three, one]] {
            let point = glam::Vec3::from_array(first.vertex.pos);
            low = low.min(point);
            high = high.max(point);
            if first.key == last.key || (!slopes && (point.z - last.vertex.pos[2]).abs() > 1.) {
                continue;
            }
            let mut key = [first.key, last.key];
            key.sort_unstable();
            let _edge = welded
                .entry(key)
                .and_modify(|edge| *edge = None)
                .or_insert(Some((last, first, face.material)));
        }
    }
    (welded.into_values().flatten().collect(), low, high)
}

/// Bridge short distances between opposing open edges, without spanning a model's side borders.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "project and interpolate a narrow strip between boundary edges"
)]
pub(super) fn stitch(triangles: &mut Vec<Triangle>, width: f32, base_height: f32) {
    let (boundary, low, high) = weld_boundary(triangles, true);
    let edges = match_segmented_edges(&boundary);
    let mut strips = Vec::new();
    for (index, &(left, right, _)) in edges.iter().enumerate() {
        let start = glam::Vec3::from_array(left.vertex.pos);
        let delta = glam::Vec3::from_array(right.vertex.pos) - start;
        let length = delta.length();
        if length <= 0.01 {
            continue;
        }
        let direction = delta / length;
        for (mate, &(other_first, other_last, _)) in edges.iter().enumerate().skip(index + 1) {
            let other = glam::Vec3::from_array(other_first.vertex.pos);
            let other_delta = glam::Vec3::from_array(other_last.vertex.pos) - other;
            let run = direction.dot(other_delta);
            if run >= -0.995 * other_delta.length() {
                continue;
            }
            let end = direction.dot(other - start);
            let from = (end + run).max(0.);
            let to = end.min(length);
            let overlap = to - from;
            if overlap <= 0.01 {
                continue;
            }
            let first_span = [from / length, to / length];
            let second_span = [(to - end) / run, (from - end) / run];
            let first = [start + direction * from, start + direction * to];
            let second = second_span.map(|fraction| other + other_delta * fraction);
            let offsets = [first[0] - second[1], first[1] - second[0]];
            let gap = offsets[0].length().max(offsets[1].length());
            let meets_base = [first, second]
                .iter()
                .any(|edge| edge.iter().all(|point| (point.z - low.z).abs() <= 0.01));
            let base_return = gap <= base_height
                && meets_base
                && offsets
                    .iter()
                    .all(|offset| offset.with_z(0.).length() <= 0.01);
            if gap <= 0.01 || (!base_return && gap > width) || overlap < gap {
                continue;
            }
            let at_module_side = (0..2).any(|axis| {
                [low[axis], high[axis]].into_iter().any(|side| {
                    first
                        .into_iter()
                        .chain(second)
                        .all(|point| (point[axis] - side).abs() <= 0.01)
                })
            });
            if !at_module_side {
                strips.push((
                    base_return,
                    gap,
                    overlap,
                    index,
                    mate,
                    first_span,
                    second_span,
                ));
            }
        }
    }
    strips.sort_unstable_by(|left, right| {
        right.0.cmp(&left.0).then_with(|| {
            if left.0 {
                right.2.total_cmp(&left.2)
            } else {
                left.1.total_cmp(&right.1)
            }
        })
    });
    let mut stitched = vec![Vec::<[f32; 2]>::new(); edges.len()];
    for (_, _, _, index, mate, first, second) in strips {
        let overlaps = |spans: &[[f32; 2]], [from, to]: [f32; 2]| {
            spans
                .iter()
                .any(|&[begin, end]| from < end - 0.0001 && to > begin + 0.0001)
        };
        if overlaps(&stitched[index], first) || overlaps(&stitched[mate], second) {
            continue;
        }
        append_strip(triangles, edges[index], edges[mate], first, second);
        stitched[index].push(first);
        stitched[mate].push(second);
    }
}

/// Render both sides of the strip, preserving adjacent UVs where the materials match.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "subtract finite mesh positions to calculate a face normal"
)]
fn append_strip(
    triangles: &mut Vec<Triangle>,
    (left, right, material): Edge,
    (other_left, other_right, other_material): Edge,
    first_span: [f32; 2],
    second_span: [f32; 2],
) {
    let interpolate = |from: Endpoint, to: Endpoint, fraction| Vertex {
        pos: glam::Vec3::from_array(from.vertex.pos)
            .lerp(glam::Vec3::from_array(to.vertex.pos), fraction)
            .to_array(),
        uv: glam::Vec2::from_array(from.vertex.uv)
            .lerp(glam::Vec2::from_array(to.vertex.uv), fraction)
            .to_array(),
        normal: [0.; 3],
    };
    let [start, end] = first_span.map(|fraction| interpolate(left, right, fraction));
    let [mut far_end, mut far_start] =
        second_span.map(|fraction| interpolate(other_left, other_right, fraction));
    if other_material != material {
        far_end.uv = end.uv;
        far_start.uv = start.uv;
    }
    for mut vertices in [[start, end, far_end], [start, far_end, far_start]] {
        let [origin, middle, last] = vertices.map(|vertex| glam::Vec3::from_array(vertex.pos));
        let normal = (middle - origin).cross(last - origin).normalize_or_zero();
        if normal == glam::Vec3::ZERO {
            continue;
        }
        for vertex in &mut vertices {
            vertex.normal = normal.to_array();
        }
        let face = Triangle {
            vertices,
            material,
            water: false,
            underwater: false,
            overhead: false,
        };
        triangles.push(reverse_face(&face));
        triangles.push(face);
    }
}

/// Append shallow planar caps with outward winding and a neighboring material.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::type_complexity,
    clippy::too_many_lines,
    clippy::cognitive_complexity,
    reason = "weld exact vertex positions and triangulate the validated boundary loops"
)]
pub(super) fn close(
    triangles: &mut Vec<Triangle>,
    mode: VisualCaps,
    palette: impl Fn(usize) -> bool,
) {
    if mode == VisualCaps::ThinSheet {
        let backing: Vec<_> = triangles.iter().map(reverse_face).collect();
        triangles.extend(backing);
        return;
    }
    let planar = matches!(
        mode,
        VisualCaps::AboveBase
            | VisualCaps::Nonvertical
            | VisualCaps::NonverticalAboveBase
            | VisualCaps::All
    );
    let original_count = triangles.len();
    let mut boundary = BTreeMap::<[u32; 3], Option<(Endpoint, Endpoint, usize)>>::new();
    let mut incoming = BTreeSet::new();
    let (mut open_edges, low, high) = weld_boundary(triangles, planar);
    let sides = [[low.x, high.x], [low.y, high.y]];
    let (bottom, top) = (low.z, high.z);
    if planar {
        open_edges = match_segmented_edges(&open_edges);
    }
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
    let junctions =
        (planar || mode == VisualCaps::ClosedBottom) && boundary.values().any(Option::is_none);
    for start in starts
        .into_iter()
        .filter(|start| !junctions || !incoming.contains(start))
    {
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
        if outline.len() < 3
            || (next.key != start
                && (mode == VisualCaps::ClosedBottom
                    || !on_module_edge
                    || (junctions && open_edges.iter().any(|outgoing| outgoing.0.key == next.key))))
        {
            continue;
        }
        outlines.push((outline, first, material));
    }
    if junctions {
        outlines.extend(junction_loops(&open_edges));
    }
    if mode == VisualCaps::ClosedBottom {
        fill_horizontal_rings(triangles, outlines, palette);
        return;
    }
    let lower_seam = if mode == VisualCaps::RaisedTwo {
        outlines
            .iter()
            .filter_map(|item| {
                let outline = &item.0;
                let first = item.1;
                let height = first.vertex.pos[2];
                let area: f32 = outline[1..]
                    .array_windows::<2>()
                    .map(|&[left, right]| {
                        cross(first.vertex.pos, left.vertex.pos, right.vertex.pos)
                    })
                    .sum();
                (height > bottom + 1.
                    && area < -1.
                    && outline
                        .iter()
                        .all(|corner| (corner.vertex.pos[2] - height).abs() <= 1.))
                .then_some(height)
            })
            .min_by(f32::total_cmp)
    } else {
        None
    };
    outlines.reverse();
    while let Some((outline, first, material)) = outlines.pop() {
        let height = first.vertex.pos[2];
        if !planar
            && (outline
                .iter()
                .any(|corner| (corner.vertex.pos[2] - height).abs() > 1.)
                || (mode == VisualCaps::Raised && height < bottom + 3.5)
                || (mode == VisualCaps::RaisedTwo && height <= lower_seam.unwrap_or(bottom) + 1.)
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
            && outline.iter().any(|corner| {
                let distance: f32 = (0..3)
                    .map(|i| (corner.vertex.pos[i] - first.vertex.pos[i]) * normal[i])
                    .sum();
                distance.abs() > if mode == VisualCaps::All { 2. } else { 0.5 }
            })
        {
            outlines.extend(
                split_folded_outline(&outline)
                    .into_iter()
                    .flatten()
                    .filter_map(|piece| {
                        piece.first().copied().map(|start| (piece, start, material))
                    }),
            );
            continue;
        }
        if planar
            && ((matches!(
                mode,
                VisualCaps::Nonvertical | VisualCaps::NonverticalAboveBase
            ) && normal[2].abs() <= 0.017_452_4)
                || (mode == VisualCaps::NonverticalAboveBase
                    && outline
                        .iter()
                        .all(|corner| corner.vertex.pos[2] <= bottom + 0.25)))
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
    if planar {
        back_exposed_slopes(triangles, original_count, mode, bottom);
        return;
    }
    if triangles.len() == original_count
        && !matches!(mode, VisualCaps::ClosedBottom | VisualCaps::RaisedTwo)
    {
        back_horizontal_faces(triangles, mode, bottom, top);
    }
}

/// Back sloped sheets whose underside is open, keeping their original footprint and UVs.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::suboptimal_flops,
    reason = "compare the surface with downward-facing triangles along a vertical ray"
)]
fn back_exposed_slopes(
    triangles: &mut Vec<Triangle>,
    original_count: usize,
    mode: VisualCaps,
    bottom: f32,
) {
    let downsides: Vec<_> = triangles
        .iter()
        .map(|face| face.vertices.map(|vertex| vertex.pos))
        .filter(|&[first, second, third]| cross(first, second, third) < -0.0001)
        .collect();
    let exposed: Vec<_> = triangles[..original_count]
        .iter()
        .flat_map(|face| {
            let [first, second, third] = face.vertices.map(|vertex| vertex.pos);
            if face.vertices[0].normal[2] <= 0.017_452_4
                || (matches!(
                    mode,
                    VisualCaps::AboveBase | VisualCaps::NonverticalAboveBase
                ) && [first, second, third]
                    .iter()
                    .all(|point| point[2] <= bottom + 0.25))
            {
                return Vec::new();
            }
            back_uncovered(face, &downsides)
        })
        .collect();
    triangles.extend(exposed);
}

/// Split a convex polygon along a signed plane, retaining its texture coordinates.
#[allow(
    clippy::float_arithmetic,
    reason = "interpolate the vertex at a plane crossing"
)]
fn split_polygon(
    polygon: &[Vertex],
    distance: impl Fn([f32; 3]) -> f32,
) -> (Vec<Vertex>, Vec<Vertex>) {
    let mut inside = Vec::new();
    let mut outside = Vec::new();
    let Some(&last) = polygon.last() else {
        return (inside, outside);
    };
    let (mut previous, mut previous_distance) = (last, distance(last.pos));
    for &current in polygon {
        let signed = distance(current.pos);
        if (signed <= 0.) != (previous_distance <= 0.) {
            let fraction = previous_distance / (previous_distance - signed);
            let pos = glam::Vec3::from_array(previous.pos)
                .lerp(current.pos.into(), fraction)
                .to_array();
            let uv = glam::Vec2::from_array(previous.uv)
                .lerp(current.uv.into(), fraction)
                .to_array();
            let crossing = Vertex { pos, uv, ..current };
            inside.push(crossing);
            outside.push(crossing);
        }
        if signed <= 0. {
            inside.push(current);
        } else {
            outside.push(current);
        }
        previous = current;
        previous_distance = signed;
    }
    (inside, outside)
}

/// Signed area of a convex polygon projected onto the floor.
fn footprint_area(polygon: &[Vertex]) -> f32 {
    let Some((anchor, rest)) = polygon.split_first() else {
        return 0.;
    };
    rest.array_windows::<2>()
        .map(|&[left, right]| cross(anchor.pos, left.pos, right.pos))
        .sum()
}

/// Back only the part of each sheet visible through its missing underside.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "subtract projected underside coverage and triangulate the convex remainders"
)]
fn back_uncovered(face: &Triangle, covers: &[[[f32; 3]; 3]]) -> Vec<Triangle> {
    let bounds = |points: [[f32; 3]; 3]| {
        from_fn::<_, 2, _>(|axis| {
            let [first, middle, last] = points.map(|point| point[axis]);
            [first.min(middle).min(last), first.max(middle).max(last)]
        })
    };
    let footprint = bounds(face.vertices.map(|vertex| vertex.pos));
    let mut uncovered = vec![face.vertices.to_vec()];
    for &[start, middle, end] in covers {
        if uncovered.is_empty() {
            break;
        }
        if footprint
            .iter()
            .zip(bounds([start, middle, end]))
            .any(|(&[low, high], [other_low, other_high])| high <= other_low || low >= other_high)
        {
            continue;
        }
        let origin = glam::Vec3::from_array(start);
        let normal =
            (glam::Vec3::from_array(middle) - origin).cross(glam::Vec3::from_array(end) - origin);
        let mut remaining = Vec::new();
        for polygon in uncovered {
            let (mut inside, outside) = split_polygon(&polygon, |point| {
                0.01_f32.mul_add(
                    normal.z,
                    (glam::Vec3::from_array(point) - origin).dot(normal),
                )
            });
            let mut pieces = vec![outside];
            for [left, right] in [[start, middle], [middle, end], [end, start]] {
                let (clipped, remainder) =
                    split_polygon(&inside, |point| cross(left, right, point));
                pieces.push(remainder);
                inside = clipped;
            }
            if footprint_area(&inside) > 0.0001 {
                remaining.extend(
                    pieces
                        .into_iter()
                        .filter(|piece| footprint_area(piece) > 0.0001),
                );
            } else {
                remaining.push(polygon);
            }
        }
        uncovered = remaining;
    }
    let mut backing = Vec::new();
    for polygon in &uncovered {
        let Some((anchor, rest)) = polygon.split_first() else {
            continue;
        };
        for &[left, right] in rest.array_windows::<2>() {
            if cross(anchor.pos, left.pos, right.pos) > 0.0001 {
                let mut patch = face.clone();
                patch.vertices = [*anchor, left, right];
                backing.push(reverse_face(&patch));
            }
        }
    }
    backing
}

/// Reverse the rendering side of one face without changing its material or UVs.
#[allow(
    clippy::float_arithmetic,
    reason = "negate each component of the face normal"
)]
fn reverse_face(face: &Triangle) -> Triangle {
    let mut reverse = face.clone();
    reverse.vertices.swap(1, 2);
    for vertex in &mut reverse.vertices {
        vertex.normal = vertex.normal.map(|component| -component);
    }
    reverse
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
                    VisualCaps::AboveBase
                    | VisualCaps::Nonvertical
                    | VisualCaps::ThinSheet
                    | VisualCaps::NonverticalAboveBase
                    | VisualCaps::ClosedBottom
                    | VisualCaps::RaisedTwo
                    | VisualCaps::All => false,
                })
        })
        .map(reverse_face)
        .collect();
    triangles.extend(extra);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stitches_a_vertical_base_seam_and_keeps_the_module_side_open() {
        let face = |positions: [[f32; 3]; 3]| Triangle {
            vertices: positions.map(|pos| Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0.; 2],
            }),
            material: 0,
            water: false,
            underwater: false,
            overhead: false,
        };
        let mut mesh = vec![
            face([[0., -2., 0.], [8., -2., 0.], [8., 0., 0.]]),
            face([[0., -2., 0.], [8., 0., 0.], [0., 0., 0.]]),
            face([[0., -2., 2.], [0., 0., 2.], [8., 0., 2.]]),
            face([[0., -2., 2.], [8., 0., 2.], [8., -2., 2.]]),
            face([[0., 4., 0.], [8., 4., 0.], [8., 6., 0.]]),
        ];
        stitch(&mut mesh, 1., 2.);
        let repair: Vec<_> = mesh.iter().skip(5).collect();
        assert_eq!(repair.len(), 4);
        assert!(repair
            .iter()
            .flat_map(|patch| patch.vertices)
            .all(|vertex| { vertex.pos[1].abs() < f32::EPSILON }));
    }

    #[test]
    #[allow(
        clippy::float_arithmetic,
        reason = "assert approximate area after clipping the projected face"
    )]
    fn underside_backing_excludes_existing_coverage() {
        let face = Triangle {
            vertices: [[0., 0., 2.], [4., 0., 2.], [0., 4., 2.]].map(|pos| Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0.; 2],
            }),
            material: 0,
            water: false,
            underwater: false,
            overhead: false,
        };
        let cover = [[0., 0., 0.], [0., 2., 0.], [2., 0., 0.]];
        let area: f32 = back_uncovered(&face, &[cover])
            .iter()
            .map(|patch| {
                let [start, middle, end] = patch.vertices.map(|vertex| vertex.pos);
                -cross(start, middle, end) * 0.5
            })
            .sum();
        assert!((area - 6.).abs() < 0.0001);
    }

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

    #[test]
    #[allow(
        clippy::float_arithmetic,
        reason = "measure the exact projected area of the test rims"
    )]
    fn bottom_rims_leave_nested_holes_open() {
        let rim = |points: [[f32; 2]; 4]| {
            points.map(|[east, north]| {
                Endpoint::from(Vertex {
                    pos: [east, north, 0.],
                    normal: [0., 0., -1.],
                    uv: [0.; 2],
                })
            })
        };
        let outer = rim([[0., 0.], [4., 0.], [4., 4.], [0., 4.]]);
        let inner = rim([[1., 1.], [1., 3.], [3., 3.], [3., 1.]]);
        let [first_outer, ..] = outer;
        let [first_inner, ..] = inner;
        let mut faces = Vec::<Triangle>::new();
        fill_horizontal_rings(
            &mut faces,
            vec![
                (outer.to_vec(), first_outer, 0),
                (inner.to_vec(), first_inner, 0),
            ],
            |_| false,
        );
        let area = faces
            .iter()
            .map(|face| {
                let [first, middle, last] = face.vertices.map(|vertex| vertex.pos);
                cross(first, middle, last).abs() * 0.5
            })
            .sum::<f32>();
        assert!((area - 12.).abs() < 0.0001);
    }
}
