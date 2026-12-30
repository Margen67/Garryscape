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

/// A candidate strip joining two overlapping edge spans.
struct SeamPair {
    /// Prefer long returns that join a base to the wall above it.
    base_return: bool,
    /// Use a downward-facing surface with planar UVs.
    underside: bool,
    /// The return joins horizontal edges at different levels along the base.
    base_fold: bool,
    /// Greatest distance across the seam.
    gap: f32,
    /// Length over which the two edges overlap.
    overlap: f32,
    /// Indices of the boundary edges to join.
    edges: [usize; 2],
    /// Fractions covered along each of the edges, in strip order.
    spans: [[f32; 2]; 2],
}

/// Bridge short distances between opposing open edges, without spanning a model's side borders.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "project and interpolate a narrow strip between boundary edges"
)]
pub(super) fn stitch(
    triangles: &mut Vec<Triangle>,
    width: f32,
    base_height: f32,
    underside_width: f32,
    palette: impl Fn(usize) -> bool,
) {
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
            let other_start = glam::Vec3::from_array(other_first.vertex.pos);
            let other_end = glam::Vec3::from_array(other_last.vertex.pos);
            let same_direction = direction.dot(other_end - other_start) > 0.;
            let [other, other_limit] = if same_direction {
                [other_end, other_start]
            } else {
                [other_start, other_end]
            };
            let other_delta = other_limit - other;
            let run = direction.dot(other_delta);
            if run >= -0.985 * other_delta.length() {
                continue;
            }
            let end = direction.dot(other - start);
            let Some((first_range, second_span, overlap)) = overlapping_spans(length, end, run)
            else {
                continue;
            };
            let first_span = first_range.map(|distance| distance / length);
            let first = first_range.map(|distance| start + direction * distance);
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
            let projected_normal = direction.cross(second[0] - first[0]).z;
            let base_fold = meets_base
                && projected_normal.abs() > 0.01
                && direction.z.abs() <= 0.001
                && other_delta.z.abs() <= 0.01
                && offsets[0].z.abs() > 0.01;
            let underside = gap <= underside_width
                && (base_fold || (!same_direction && projected_normal < -0.01));
            if same_direction && !(base_fold && underside) {
                continue;
            }
            if gap <= 0.01 || (!base_return && !underside && gap > width) || overlap < gap {
                continue;
            }
            if !on_module_border([first, second], low, high) {
                strips.push(SeamPair {
                    base_return,
                    underside,
                    base_fold,
                    gap,
                    overlap,
                    edges: [index, mate],
                    spans: [
                        first_span,
                        if same_direction {
                            [1. - second_span[0], 1. - second_span[1]]
                        } else {
                            second_span
                        },
                    ],
                });
            }
        }
    }
    stitch_pairs(triangles, &edges, strips, &palette);
    if underside_width > 0. {
        cap_base_corners(triangles, underside_width, palette);
    }
}

/// Intersect a forward and a backward directed edge along the first edge's axis.
#[allow(
    clippy::float_arithmetic,
    reason = "intersect projected boundary segments"
)]
fn overlapping_spans(length: f32, end: f32, run: f32) -> Option<([f32; 2], [f32; 2], f32)> {
    let from = (end + run).max(0.);
    let to = end.min(length);
    let overlap = to - from;
    (overlap > 0.01).then_some(([from, to], [(to - end) / run, (from - end) / run], overlap))
}

/// Keep vertical closures off the two adjoining sides of each module.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "compare position components at the two horizontal bounds"
)]
fn on_module_border(edges: [[glam::Vec3; 2]; 2], low: glam::Vec3, high: glam::Vec3) -> bool {
    (0..2).any(|axis| {
        [low[axis], high[axis]].into_iter().any(|side| {
            edges
                .into_iter()
                .flatten()
                .all(|point| (point[axis] - side).abs() <= 0.01)
        })
    })
}

/// Apply the closest non-overlapping strips along each boundary, after any base returns.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "compare candidate intervals on validated boundary edges"
)]
fn stitch_pairs(
    triangles: &mut Vec<Triangle>,
    edges: &[Edge],
    mut strips: Vec<SeamPair>,
    palette: impl Fn(usize) -> bool,
) {
    strips.sort_unstable_by(|left, right| {
        right.base_return.cmp(&left.base_return).then_with(|| {
            if left.base_return {
                right.overlap.total_cmp(&left.overlap)
            } else {
                left.gap.total_cmp(&right.gap)
            }
        })
    });
    let mut stitched = vec![Vec::<[f32; 2]>::new(); edges.len()];
    let mut folds = Vec::new();
    for strip in strips {
        let [index, mate] = strip.edges;
        let [first, second] = strip.spans;
        let second_range = [second[0].min(second[1]), second[0].max(second[1])];
        let overlaps = |spans: &[[f32; 2]], [from, to]: [f32; 2]| {
            spans
                .iter()
                .any(|&[begin, end]| from < end - 0.0001 && to > begin + 0.0001)
        };
        if overlaps(&stitched[index], first) || overlaps(&stitched[mate], second_range) {
            continue;
        }
        let left = edges[index];
        let right = edges[mate];
        let mut corners = [
            interpolate_edge(left, first[0]),
            interpolate_edge(left, first[1]),
            interpolate_edge(right, second[0]),
            interpolate_edge(right, second[1]),
        ];
        let material = left.2;
        if right.2 != material {
            corners[2].uv = corners[1].uv;
            corners[3].uv = corners[0].uv;
        }
        append_strip(
            triangles,
            corners,
            material,
            strip.underside,
            palette(material),
        );
        if strip.underside && strip.base_fold {
            folds.push((index, first[0], corners, material));
        }
        stitched[index].push(first);
        stitched[mate].push(second_range);
    }
    // A segmented ledge can leave sub-unit gaps between otherwise continuous base folds.
    folds.sort_unstable_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    for &[previous, next] in folds.array_windows::<2>() {
        let [_, near_end, far_end, _] = previous.2;
        let [near_start, _, _, far_start] = next.2;
        let distance = |from: Vertex, to: Vertex| {
            glam::Vec3::from_array(from.pos).distance(glam::Vec3::from_array(to.pos))
        };
        if previous.0 == next.0
            && previous.3 == next.3
            && distance(near_end, near_start) <= 0.25
            && distance(far_end, far_start) <= 0.25
        {
            append_strip(
                triangles,
                [near_end, near_start, far_start, far_end],
                previous.3,
                true,
                palette(previous.3),
            );
        }
    }
}

/// Close a short base outline that ends on two perpendicular module sides.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "trace and triangulate a validated base perimeter"
)]
fn cap_base_corners(triangles: &mut Vec<Triangle>, width: f32, palette: impl Fn(usize) -> bool) {
    let (edges, low, high) = weld_boundary(triangles, true);
    let base_edges: Vec<_> = match_segmented_edges(&edges)
        .into_iter()
        .filter(|&(first, last, _)| {
            [first, last]
                .into_iter()
                .all(|point| (point.vertex.pos[2] - low.z).abs() <= 0.01)
        })
        .collect();
    for &(first, initial_end, material) in &base_edges {
        if base_edges.iter().any(|edge| edge.1.key == first.key) {
            continue;
        }
        let mut end = initial_end;
        let mut outline = vec![first, end];
        while let Some(&(_, next, _)) = base_edges.iter().find(|edge| edge.0.key == end.key) {
            if outline.iter().any(|point| point.key == next.key) {
                break;
            }
            outline.push(next);
            end = next;
        }
        let [start_x, start_y, height] = first.vertex.pos;
        let [end_x, end_y, _] = end.vertex.pos;
        // Trim can protrude slightly beyond the base of a modular wall.
        let side_tolerance = (width * 0.1).clamp(0.01, 1.);
        let on_x = |value: f32| (value - low.x).abs().min((value - high.x).abs()) <= side_tolerance;
        let on_y = |value: f32| (value - low.y).abs().min((value - high.y).abs()) <= side_tolerance;
        let candidate_corner = [
            (on_x(start_x) && on_y(end_y), [start_x, end_y, height]),
            (on_y(start_y) && on_x(end_x), [end_x, start_y, height]),
        ]
        .into_iter()
        .find_map(|(on_sides, corner)| {
            (on_sides
                && !outline.iter().any(|point| {
                    let [east, north, _] = point.vertex.pos;
                    let east_run = (east - corner[0]).abs();
                    let north_run = (north - corner[1]).abs();
                    east_run > width || north_run > width || (east_run <= 0.01 && north_run <= 0.01)
                }))
            .then_some(corner)
        });
        let Some(corner) = candidate_corner else {
            continue;
        };
        let mut points: Vec<_> = outline.iter().map(|vertex| vertex.vertex.pos).collect();
        points.push(corner);
        let area: f32 = points[1..]
            .array_windows::<2>()
            .map(|&[left, right]| cross(first.vertex.pos, left, right))
            .sum();
        if area.abs() <= 0.01 {
            continue;
        }
        if area > 0. {
            points.reverse();
        }
        for indices in triangulate(&points, -1.) {
            triangles.push(Triangle {
                vertices: indices
                    .map(|index| surface_vertex(points[index], first.vertex, palette(material))),
                material,
                water: false,
                underwater: false,
                overhead: false,
            });
        }
    }
}

/// Texture a flat underside with the scenery cap UV projection.
#[allow(
    clippy::float_arithmetic,
    reason = "use the same planar projection as horizontal caps"
)]
fn surface_vertex(pos: [f32; 3], reference: Vertex, palette: bool) -> Vertex {
    Vertex {
        pos,
        normal: [0., 0., -1.],
        uv: if palette {
            reference.uv
        } else {
            [pos[0] / 43.52, -pos[1] / 43.52]
        },
    }
}

/// Interpolate a seam vertex along the original boundary.
fn interpolate_edge((from, to, _): Edge, fraction: f32) -> Vertex {
    Vertex {
        pos: glam::Vec3::from_array(from.vertex.pos)
            .lerp(glam::Vec3::from_array(to.vertex.pos), fraction)
            .to_array(),
        uv: glam::Vec2::from_array(from.vertex.uv)
            .lerp(glam::Vec2::from_array(to.vertex.uv), fraction)
            .to_array(),
        normal: [0.; 3],
    }
}

/// Project underside UVs across the strip and preserve edge UVs on other seams.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    reason = "subtract finite mesh positions to calculate a face normal"
)]
fn append_strip(
    triangles: &mut Vec<Triangle>,
    [start, end, far_end, far_start]: [Vertex; 4],
    material: usize,
    underside: bool,
    palette: bool,
) {
    for mut vertices in [[start, end, far_end], [start, far_end, far_start]] {
        let [origin, middle, last] = vertices.map(|vertex| glam::Vec3::from_array(vertex.pos));
        let normal = (middle - origin).cross(last - origin).normalize_or_zero();
        if normal == glam::Vec3::ZERO {
            continue;
        }
        for vertex in &mut vertices {
            if underside {
                vertex.uv = surface_vertex(vertex.pos, start, palette).uv;
            }
            vertex.normal = normal.to_array();
        }
        let face = Triangle {
            vertices,
            material,
            water: false,
            underwater: false,
            overhead: false,
        };
        if !underside || normal.z > 0. {
            triangles.push(reverse_face(&face));
        }
        if !underside || normal.z < 0. {
            triangles.push(face);
        }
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
    limits: Option<&BTreeMap<String, f32>>,
    unit: f32,
) {
    if mode == VisualCaps::ThinSheet {
        back_selected(triangles, triangles.len(), |_| true);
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
    let rim_materials: BTreeMap<_, _> = open_edges
        .iter()
        .map(|&(from, to, material)| ((from.key, to.key), material))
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
        if let Some(fields) = limits {
            let limit = |key: &str, default: f32| fields.get(key).copied().unwrap_or(default);
            let elevation = (height - bottom) / unit;
            let span = (top - bottom) / unit;
            let orientation = normal[2].abs();
            let size = areas
                .into_iter()
                .map(|value| value * value)
                .sum::<f32>()
                .sqrt()
                / (2. * unit * unit);
            let width = [0, 1]
                .map(|index| {
                    let coords = outline.iter().map(|corner| corner.vertex.pos[index]);
                    (coords.clone().fold(f32::NEG_INFINITY, f32::max)
                        - coords.fold(f32::INFINITY, f32::min))
                        / unit
                })
                .into_iter()
                .fold(0., f32::max);
            if elevation <= limit("minHeight", f32::NEG_INFINITY)
                || elevation > limit("maxHeight", f32::INFINITY)
                || elevation < span * limit("minHeightPercent", 0.) / 100.
                || elevation > span * limit("maxHeightPercent", 100.) / 100.
                || orientation <= limit("minAbsNormalZ", -1.)
                || orientation > limit("maxAbsNormalZ", 1.)
                || size < limit("minArea", 0.)
                || size > limit("maxArea", f32::INFINITY)
                || width > limit("maxWidth", f32::INFINITY)
            {
                continue;
            }
        }
        let patch_material = perimeter_material(&outline, &rim_materials, material);
        let palette_uv = palette(patch_material).then(|| {
            outline
                .iter()
                .zip(outline.iter().cycle().skip(1))
                .find_map(|(left, right)| {
                    (rim_materials.get(&(left.key, right.key)) == Some(&patch_material))
                        .then_some(left.vertex.uv)
                })
                .unwrap_or(first.vertex.uv)
        });
        for indices in triangulate(&points, area.signum()) {
            let vertices = indices.map(|index| {
                let mut vertex = outline[index].vertex;
                vertex.normal = normal;
                vertex.uv =
                    palette_uv.unwrap_or([points[index][0] / 43.52, -points[index][1] / 43.52]);
                vertex
            });
            triangles.push(Triangle {
                vertices,
                water: false,
                material: patch_material,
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

/// Choose the material covering the greatest length of the opening's original rim.
#[allow(
    clippy::float_arithmetic,
    reason = "sum native boundary lengths by material"
)]
fn perimeter_material(
    outline: &[Endpoint],
    materials: &BTreeMap<([u32; 3], [u32; 3]), usize>,
    fallback: usize,
) -> usize {
    let mut lengths = BTreeMap::<usize, f32>::new();
    for (left, right) in outline.iter().zip(outline.iter().cycle().skip(1)) {
        if let Some(&material) = materials.get(&(left.key, right.key)) {
            let distance = glam::Vec3::from_array(left.vertex.pos)
                .distance(glam::Vec3::from_array(right.vertex.pos));
            *lengths.entry(material).or_default() += distance;
        }
    }
    lengths
        .into_iter()
        .max_by(|left, right| {
            left.1
                .total_cmp(&right.1)
                .then_with(|| (left.0 == fallback).cmp(&(right.0 == fallback)))
        })
        .map_or(fallback, |(material, _)| material)
}

/// Back sloped sheets whose underside is open, keeping their original footprint and UVs.
#[allow(
    clippy::arithmetic_side_effects,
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
            let origin = glam::Vec3::from_array(first);
            let normal = (glam::Vec3::from_array(second) - origin)
                .cross(glam::Vec3::from_array(third) - origin);
            if normal.z <= normal.length() * 0.017_452_4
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

/// Bake the missing winding of selected faces while retaining their original UVs and material.
pub(super) fn back_selected(
    triangles: &mut Vec<Triangle>,
    source_count: usize,
    selected: impl Fn(usize) -> bool,
) {
    let key = |face: &Triangle| {
        let [first, second, third] = face.vertices.map(|vertex| Endpoint::from(vertex).key);
        let canonical = [
            [first, second, third],
            [second, third, first],
            [third, first, second],
        ]
        .into_iter()
        .min();
        (face.material, canonical)
    };
    let mut existing: BTreeSet<_> = triangles
        .iter()
        .filter(|face| selected(face.material))
        .map(key)
        .collect();
    let backing: Vec<_> = triangles
        .iter()
        .take(source_count)
        .filter(|face| selected(face.material))
        .map(reverse_face)
        .filter(|face| existing.insert(key(face)))
        .collect();
    triangles.extend(backing);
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

/// Continue recessed railing bases to the supporting bevel.
#[allow(clippy::float_arithmetic, reason = "native vertex and UV offsets")]
pub(super) fn extend_base(triangles: &mut Vec<Triangle>, unit: f32, length: f32) {
    let (edges, low, _) = weld_boundary(triangles, true);
    for (left, right, material) in edges {
        let ends = [left.vertex, right.vertex];
        if ends.iter().all(|vertex| {
            (64_f32.mul_add(unit, vertex.pos[1])).abs() < 0.01
                && (vertex.pos[2] - low.z).abs() < 0.01
        }) {
            let [start, end] = ends.map(|mut vertex| {
                vertex.pos[1] = length.mul_add(-unit, vertex.pos[1]);
                vertex.uv[1] -= length / 128.;
                vertex
            });
            append_strip(
                triangles,
                [left.vertex, right.vertex, end, start],
                material,
                false,
                false,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(positions: [[f32; 3]; 3]) -> Triangle {
        Triangle {
            vertices: positions.map(|pos| Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0.; 2],
            }),
            material: 0,
            water: false,
            underwater: false,
            overhead: false,
        }
    }

    #[test]
    fn stitches_a_vertical_base_seam_and_keeps_the_module_side_open() {
        let mut mesh = vec![
            face([[0., -2., 0.], [8., -2., 0.], [8., 0., 0.]]),
            face([[0., -2., 0.], [8., 0., 0.], [0., 0., 0.]]),
            face([[0., -2., 2.], [0., 0., 2.], [8., 0., 2.]]),
            face([[0., -2., 2.], [8., 0., 2.], [8., -2., 2.]]),
            face([[0., 4., 0.], [8., 4., 0.], [8., 6., 0.]]),
        ];
        stitch(&mut mesh, 1., 2., 0., |_| false);
        let repair: Vec<_> = mesh.iter().skip(5).collect();
        assert_eq!(repair.len(), 4);
        assert!(repair
            .iter()
            .flat_map(|patch| patch.vertices)
            .all(|vertex| { vertex.pos[1].abs() < f32::EPSILON }));
    }

    #[test]
    fn caps_an_open_corner_on_its_bottom_plane() {
        let mut mesh = vec![
            face([[0., 0., 4.], [0., 0., 0.], [4., 0., 0.]]),
            face([[4., 0., 4.], [4., 0., 0.], [4., 4., 0.]]),
        ];
        cap_base_corners(&mut mesh, 4., |_| false);
        let caps: Vec<_> = mesh.iter().skip(2).collect();
        assert_eq!(caps.len(), 2);
        assert!(caps.iter().flat_map(|patch| patch.vertices).all(|vertex| {
            vertex.pos[2].abs() < f32::EPSILON && vertex.normal[2].is_sign_negative()
        }));
    }

    #[test]
    fn uses_the_dominant_rim_material_on_a_mixed_trim() {
        let rectangle = [[0., 0., 0.], [10., 0., 0.], [10., 2., 0.], [0., 2., 0.]];
        let [first, second, third, fourth] = rectangle.map(|pos| {
            Endpoint::from(Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0.; 2],
            })
        });
        let materials = BTreeMap::from([
            ((first.key, second.key), 1),
            ((second.key, third.key), 2),
            ((third.key, fourth.key), 2),
            ((fourth.key, first.key), 2),
        ]);
        assert_eq!(
            perimeter_material(&[first, second, third, fourth], &materials, 1),
            2
        );
    }

    #[test]
    fn adds_only_missing_backfaces_for_selected_materials() {
        let selected = face([[0., 0., 0.], [4., 0., 0.], [0., 4., 0.]]);
        let existing = face([[0., 0., 1.], [4., 0., 1.], [0., 4., 1.]]);
        let mut unselected = face([[0., 0., 2.], [4., 0., 2.], [0., 4., 2.]]);
        unselected.material = 1;
        let mut mesh = vec![
            selected.clone(),
            existing.clone(),
            reverse_face(&existing),
            unselected,
        ];
        back_selected(&mut mesh, 4, |material| material == 0);
        assert_eq!(mesh.len(), 5);
        assert_eq!(mesh.last(), Some(&reverse_face(&selected)));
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
        close(&mut mesh, VisualCaps::Bottom, |_| false, None, 1.);
        close(&mut grounded, VisualCaps::Raised, |_| false, None, 1.);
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
