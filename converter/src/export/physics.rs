// SPDX-License-Identifier: AGPL-3.0-or-later
//! Merge adjoining terrain faces before baking convex collision.
use crate::region::Triangle;
use core::{
    borrow::Borrow,
    mem,
    ops::{Bound, RangeInclusive},
};
use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};

/// A terrain point in DMX space.
#[derive(Clone, Copy)]
struct Point([f32; 3]);

impl Point {
    /// An exact vertex key with both floating-point zero encodings normalized.
    fn key(self) -> [u32; 3] {
        self.0.map(|value| {
            let bits = value.to_bits();
            if bits == (-0.0_f32).to_bits() {
                0
            } else {
                bits
            }
        })
    }
}

/// The directed edges of an outward-wound terrain polygon.
fn edges(points: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
}

/// Remove every shared edge and trace the remaining perimeter.
fn boundary(left: &[Point], right: &[Point]) -> Option<Vec<Point>> {
    let mut segments = BTreeMap::new();
    for (first, second) in edges(left).chain(edges(right)) {
        let key = (first.key(), second.key());
        if segments.remove(&(key.1, key.0)).is_none() && segments.insert(key, second).is_some() {
            return None;
        }
    }
    let mut remaining = BTreeMap::new();
    for ((first, _), second) in segments {
        if remaining.insert(first, second).is_some() {
            return None;
        }
    }
    let start = *remaining.first_key_value()?.0;
    let mut outline = Vec::with_capacity(remaining.len());
    let mut key = start;
    while let Some(next) = remaining.remove(&key) {
        outline.push(next);
        key = next.key();
    }
    (key == start && remaining.is_empty()).then_some(outline)
}

/// Turn in the projected terrain plane.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "keep the two products symmetric for projected orientation"
)]
fn turn(Point([ax, ay, _]): Point, Point([bx, by, _]): Point, Point([cx, cy, _]): Point) -> f64 {
    (f64::from(bx) - f64::from(ax)) * (f64::from(cy) - f64::from(ay))
        - (f64::from(by) - f64::from(ay)) * (f64::from(cx) - f64::from(ax))
}

/// Measure collinearity in Source units so long edges tolerate float rounding.
#[allow(
    clippy::float_arithmetic,
    reason = "scale the turn tolerance by the edge length"
)]
fn collinear(first: Point, second: Point, point: Point) -> bool {
    let [start_x, start_y, _] = first.0.map(f64::from);
    let [end_x, end_y, _] = second.0.map(f64::from);
    let length = (end_x - start_x).abs().max((end_y - start_y).abs());
    turn(first, second, point).abs() <= length * 0.000_25_f64
}

/// Remove vertices lying on a straight edge in the horizontal projection.
fn corners(points: &[Point]) -> Vec<Point> {
    let following = points.iter().copied().cycle().skip(1);
    let previous = points
        .iter()
        .copied()
        .cycle()
        .skip(points.len().saturating_sub(1));
    previous
        .zip(points.iter().copied())
        .zip(following)
        .filter_map(|((prev, point), next)| (!collinear(prev, next, point)).then_some(point))
        .collect()
}

/// Check that one plane passes through every candidate vertex.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "explicit cross and dot products for the terrain plane"
)]
#[allow(
    clippy::many_single_char_names,
    clippy::min_ident_chars,
    reason = "plane coordinates use standard axis notation"
)]
fn within_height(
    mut points: impl Iterator<Item = Point>,
    basis: [Point; 3],
    max_slope: f64,
) -> bool {
    let [a, b, c] = basis.map(|point| point.0.map(f64::from));
    let [ux, uy, uz] = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let [vx, vy, vz] = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let [nx, ny, nz] = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
    // Keep source vertices within one Source unit of the candidate plane.
    let tolerance = nz.abs();
    let rise = tolerance * max_slope;
    (!max_slope.is_finite() || nx * nx + ny * ny <= rise * rise)
        && points.all(|point| {
            let [x, y, z] = point.0.map(f64::from);
            (nx * (x - a[0]) + ny * (y - a[1]) + nz * (z - a[2])).abs() <= tolerance
        })
}

/// Check convexity and bound the height error against all original vertices.
#[allow(clippy::float_arithmetic, reason = "compare planar turn directions")]
fn mergeable(points: &[Point], samples: impl Iterator<Item = Point>, max_slope: f64) -> bool {
    let mut vertices = BTreeSet::new();
    if !points.iter().all(|point| vertices.insert(point.key())) {
        return false;
    }
    let outline = corners(points);
    let &[first, second, third, ..] = outline.as_slice() else {
        return false;
    };
    if outline.len() > 12 || !within_height(samples, [first, second, third], max_slope) {
        return false;
    }
    let direction = turn(first, second, third).is_sign_positive();
    let convex = edges(&outline)
        .zip(outline.iter().copied().cycle().skip(2))
        .all(|((prev, point), next)| turn(prev, point, next).is_sign_positive() == direction);
    convex
}

/// Split straight edges at the neighboring outline's vertices to align shared segments.
#[allow(
    clippy::float_arithmetic,
    reason = "test whether projected vertices lie on the open edge segment"
)]
fn split_edges(outline: &[Point], neighbor: &[Point]) -> Vec<Point> {
    let mut split = Vec::new();
    for (first, second) in edges(outline) {
        split.push(first);
        let [start_x, start_y, _] = first.0;
        let [end_x, end_y, _] = second.0;
        let axis = usize::from((end_y - start_y).abs() > (end_x - start_x).abs());
        let start = first.0.get(axis).copied().unwrap_or_default();
        let end = second.0.get(axis).copied().unwrap_or_default();
        let mut between: Vec<_> = neighbor
            .iter()
            .copied()
            .filter(|&point| {
                let coord = point.0.get(axis).copied().unwrap_or_default();
                coord > start.min(end) && coord < start.max(end) && collinear(first, second, point)
            })
            .collect();
        between.sort_by(|left, right| {
            let left_coord = left.0.get(axis).copied().unwrap_or_default();
            let right_coord = right.0.get(axis).copied().unwrap_or_default();
            if start < end {
                left_coord.total_cmp(&right_coord)
            } else {
                right_coord.total_cmp(&left_coord)
            }
        });
        split.extend(between);
    }
    split
}

/// Fast projected bounding box for discarding separated patches.
fn bounds(outline: &[Point]) -> ([f32; 2], [f32; 2]) {
    let mut mins = [f32::INFINITY; 2];
    let mut maxs = [f32::NEG_INFINITY; 2];
    for &Point([x, y, _]) in outline {
        for ((min, max), coord) in mins.iter_mut().zip(&mut maxs).zip([x, y]) {
            *min = min.min(coord);
            *max = max.max(coord);
        }
    }
    (mins, maxs)
}

/// Join flat patches after the first pass, including long edges meeting shorter edges.
#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::float_arithmetic,
    reason = "region-local coordinates fit safely within the bucket index"
)]
fn span_cells(([left, _], [right, _]): ([f32; 2], [f32; 2])) -> RangeInclusive<i32> {
    (left / 64.).floor() as i32..=(right / 64.).floor() as i32
}

/// Join only nearby flat patches, retaining the original merge order.
#[allow(
    clippy::indexing_slicing,
    reason = "patch indices originate from the current polygon list"
)]
fn merge_flat(polygons: &mut [Option<Vec<Point>>], samples: &[Vec<Point>]) {
    for outline in polygons.iter_mut().flatten() {
        *outline = corners(outline);
    }
    let mut boxes: Vec<_> = polygons
        .iter()
        .map(|polygon| polygon.as_deref().map(bounds))
        .collect();
    let mut levels: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (index, polygon) in polygons.iter().enumerate() {
        if polygon.is_none() {
            continue;
        }
        let Some(&first) = samples[index].first() else {
            continue;
        };
        let height = first.key()[2];
        if samples[index].iter().all(|point| point.key()[2] == height) {
            levels.entry(height).or_default().push(index);
        }
    }
    for level in levels.values() {
        let mut spans = BTreeMap::<i32, BTreeSet<usize>>::new();
        for &index in level {
            if let Some(patch) = boxes[index] {
                for cell in span_cells(patch) {
                    let _inserted = spans.entry(cell).or_default().insert(index);
                }
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &index in level {
                let mut after = index;
                'patch: while let Some(patch) = boxes[index] {
                    let candidates: BTreeSet<_> = span_cells(patch)
                        .filter_map(|cell| spans.get(&cell))
                        .flat_map(|entries| {
                            entries.range((Bound::Excluded(after), Bound::Unbounded))
                        })
                        .copied()
                        .collect();
                    for other in candidates {
                        after = other;
                        let (Some(left), Some(right)) =
                            (polygons[index].as_ref(), polygons[other].as_ref())
                        else {
                            continue;
                        };
                        let (Some((left_min, left_max)), Some((right_min, right_max))) =
                            (boxes[index], boxes[other])
                        else {
                            continue;
                        };
                        if left_min
                            .into_iter()
                            .zip(left_max)
                            .zip(right_min.into_iter().zip(right_max))
                            .any(|((lo, hi), (other_lo, other_hi))| lo > other_hi || other_lo > hi)
                        {
                            continue;
                        }
                        let Some(joined) =
                            boundary(&split_edges(left, right), &split_edges(right, left))
                        else {
                            continue;
                        };
                        if mergeable(&joined, joined.iter().copied(), f64::INFINITY) {
                            let merged = corners(&joined);
                            boxes[index] = Some(bounds(&merged));
                            boxes[other] = None;
                            polygons[index] = Some(merged);
                            polygons[other] = None;
                            for cell in span_cells((right_min, right_max)) {
                                let entries = spans.entry(cell).or_default();
                                let _removed = entries.remove(&other);
                                let _inserted = entries.insert(index);
                            }
                            changed = true;
                            // The larger span may now touch further candidates.
                            continue 'patch;
                        }
                    }
                    break;
                }
            }
        }
    }
}

/// Reserve flat, grid-aligned rectangles before triangular border details can absorb them.
fn flat_rectangle(outline: &[Point], mut samples: impl Iterator<Item = Point>) -> bool {
    let shape = corners(outline);
    let &[first, _, _, _] = shape.as_slice() else {
        return false;
    };
    let [_, _, height] = first.key();
    edges(&shape).all(|(start, end)| {
        let [start_x, start_y, _] = start.key();
        let [end_x, end_y, _] = end.key();
        start_x == end_x || start_y == end_y
    }) && samples.all(|point| {
        let [_, _, sample_height] = point.key();
        sample_height == height
    })
}

/// A flat rectangle expressed as two ordered coordinate intervals.
#[derive(Clone, Copy)]
struct Rectangle {
    /// Each axis's minimum and maximum.
    axes: [[u32; 2]; 2],
}

/// Cut a union of rectangles into strips along one axis and join identical spans.
fn sweep_rectangles(rectangles: &[Rectangle], axis: usize) -> Option<Vec<Rectangle>> {
    let mut events = BTreeMap::new();
    for rectangle in rectangles {
        let [start, end] = *rectangle.axes.get(axis)?;
        let span = *rectangle.axes.get(1_usize.saturating_sub(axis))?;
        events
            .entry(start)
            .or_insert_with(Vec::new)
            .push((span, true));
        events
            .entry(end)
            .or_insert_with(Vec::new)
            .push((span, false));
    }
    let mut spans = BTreeSet::new();
    let mut continuing = BTreeMap::new();
    let mut result: Vec<Rectangle> = Vec::new();
    let mut slabs = events.into_iter().peekable();
    while let Some((start, changes)) = slabs.next() {
        for &(span, add) in &changes {
            if !add {
                let _: bool = spans.remove(&span);
            }
        }
        for (span, add) in changes {
            if add && !spans.insert(span) {
                return None;
            }
        }
        let Some(&(end, _)) = slabs.peek() else {
            break;
        };
        let mut combined: Vec<[u32; 2]> = Vec::new();
        for &[lo, hi] in &spans {
            if let Some(previous) = combined.last_mut().map(|span| &mut span[1]) {
                if lo < *previous {
                    return None;
                }
                if lo == *previous {
                    *previous = hi;
                    continue;
                }
            }
            combined.push([lo, hi]);
        }
        let mut next = BTreeMap::new();
        for span in combined {
            let result_index = if let Some(index) = continuing.remove(&span) {
                let rectangle: &mut Rectangle = result.get_mut(index)?;
                *rectangle.axes.get_mut(axis)? = [rectangle.axes.get(axis)?[0], end];
                index
            } else {
                let index = result.len();
                let intervals = if axis == 0 {
                    [[start, end], span]
                } else {
                    [span, [start, end]]
                };
                result.push(Rectangle { axes: intervals });
                index
            };
            let _: Option<usize> = next.insert(span, result_index);
        }
        continuing = next;
    }
    Some(result)
}

/// Detect a shared edge or an overlap. A sole corner cannot join two patches.
fn rectangles_touch(left: Rectangle, right: Rectangle) -> bool {
    let [[ax0, ax1], [ay0, ay1]] = left.axes;
    let [[bx0, bx1], [by0, by1]] = right.axes;
    let x_start = ax0.max(bx0);
    let x_end = ax1.min(bx1);
    let y_start = ay0.max(by0);
    let y_end = ay1.min(by1);
    (x_start < x_end && y_start <= y_end) || (x_start <= x_end && y_start < y_end)
}

/// Find the connected patches at one height so each can choose its own sweep direction.
fn rectangle_components(mut remaining: Vec<(usize, Rectangle)>) -> Vec<Vec<(usize, Rectangle)>> {
    let mut components = Vec::new();
    let mut work = Vec::new();
    while let Some(first) = remaining.pop() {
        let mut component = Vec::new();
        work.push(first);
        while let Some(entry) = work.pop() {
            remaining.retain(|&other| {
                if rectangles_touch(entry.1, other.1) {
                    work.push(other);
                    false
                } else {
                    true
                }
            });
            component.push(entry);
        }
        component.sort_unstable_by_key(|&(index, _)| index);
        components.push(component);
    }
    components
}

/// Extract the largest covered grid rectangle, then repartition the remaining cells.
/// This handles floors where a side entrance would split the main room in either sweep.
#[allow(
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "coordinate indices come from the rectangular grid built here"
)]
fn largest_first(rectangles: &[Rectangle]) -> Option<Vec<Rectangle>> {
    let coords = [0_usize, 1].map(|axis| {
        rectangles
            .iter()
            .flat_map(|rectangle| rectangle.axes[axis])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
    });
    let [xs, ys] = coords;
    let width = xs.len().saturating_sub(1);
    let height = ys.len().saturating_sub(1);
    let mut cells = vec![vec![false; width]; height];
    for &Rectangle {
        axes: [[left, right], [top, bottom]],
    } in rectangles
    {
        let left_col = xs.binary_search(&left).ok()?;
        let right_col = xs.binary_search(&right).ok()?;
        let top_row = ys.binary_search(&top).ok()?;
        let bottom_row = ys.binary_search(&bottom).ok()?;
        for row in cells.get_mut(top_row..bottom_row)? {
            for cell in row.get_mut(left_col..right_col)? {
                if *cell {
                    return None;
                }
                *cell = true;
            }
        }
    }
    let mut best = (0, [0; 4]);
    for top in 0..height {
        let mut common = vec![true; width];
        for (bottom, row) in cells.iter().enumerate().skip(top) {
            for (covered, &cell) in common.iter_mut().zip(row) {
                *covered &= cell;
            }
            for (left, run) in
                common
                    .chunk_by(|left, right| left == right)
                    .scan(0_usize, |start, run| {
                        let offset = *start;
                        *start = start.saturating_add(run.len());
                        Some((offset, run))
                    })
            {
                if !run[0] {
                    continue;
                }
                let area = run
                    .len()
                    .saturating_mul(bottom.saturating_sub(top).saturating_add(1));
                if area > best.0 {
                    best = (
                        area,
                        [
                            left,
                            left.saturating_add(run.len()),
                            top,
                            bottom.saturating_add(1),
                        ],
                    );
                }
            }
        }
    }
    let (_, [left, right, top, bottom]) = best;
    if left == right {
        return None;
    }
    for row in &mut cells[top..bottom] {
        row[left..right].fill(false);
    }
    let mut remaining = Vec::new();
    for (row_index, row) in cells.iter().enumerate() {
        let mut left_col = 0_usize;
        for run in row.chunk_by(|first, second| first == second) {
            let right_col = left_col.saturating_add(run.len());
            if run[0] {
                remaining.push(Rectangle {
                    axes: [
                        [xs[left_col], xs[right_col]],
                        [ys[row_index], ys[row_index.saturating_add(1)]],
                    ],
                });
            }
            left_col = right_col;
        }
    }
    let mut patched = [0_usize, 1]
        .into_iter()
        .filter_map(|axis| sweep_rectangles(&remaining, axis))
        .min_by_key(Vec::len)?;
    patched.push(Rectangle {
        axes: [[xs[left], xs[right]], [ys[top], ys[bottom]]],
    });
    Some(patched)
}

/// Preserve the exact covered area while trying both sweep directions for flat floors.
#[allow(
    clippy::indexing_slicing,
    reason = "patch indices originate from the current polygon list"
)]
fn repartition_rectangles(polygons: &mut [Option<Vec<Point>>]) {
    // Encode floats in numeric order so sorting also works for negative coordinates.
    let encode = |value: f32| {
        let bits = if value == 0. { 0 } else { value.to_bits() };
        if value.is_sign_negative() && bits != 0 {
            !bits
        } else {
            bits ^ (1_u32 << 31_u32)
        }
    };
    let decode = |key: u32| {
        let sign = 1_u32 << 31_u32;
        f32::from_bits(if key & sign == 0 { !key } else { key ^ sign })
    };
    let mut levels = BTreeMap::new();
    for (index, polygon) in polygons.iter().enumerate() {
        let Some(outline) = polygon.as_deref() else {
            continue;
        };
        if !flat_rectangle(outline, outline.iter().copied()) {
            continue;
        }
        let [_, _, height] = outline[0].key();
        let ([min_x, min_y], [max_x, max_y]) = bounds(outline);
        let axes = [
            [encode(min_x), encode(max_x)],
            [encode(min_y), encode(max_y)],
        ];
        levels
            .entry(height)
            .or_insert_with(Vec::new)
            .push((index, Rectangle { axes }));
    }
    for (height_key, level) in levels {
        for entries in rectangle_components(level) {
            if entries.len() <= 2 {
                continue;
            }
            let rectangles: Vec<_> = entries.iter().map(|&(_, rectangle)| rectangle).collect();
            let Some(best) = [0_usize, 1]
                .into_iter()
                .filter_map(|axis| sweep_rectangles(&rectangles, axis))
                .chain(largest_first(&rectangles))
                .min_by_key(Vec::len)
            else {
                continue;
            };
            if best.len() >= entries.len() {
                continue;
            }
            let mut replacement = best.into_iter();
            let height = f32::from_bits(height_key);
            for (index, _) in entries {
                polygons[index] = replacement.next().map(|rectangle| {
                    let [[min_x, max_x], [min_y, max_y]] =
                        rectangle.axes.map(|axis| axis.map(decode));
                    vec![
                        Point([min_x, min_y, height]),
                        Point([max_x, min_y, height]),
                        Point([max_x, max_y, height]),
                        Point([min_x, max_y, height]),
                    ]
                });
            }
        }
    }
}

/// Coalesce adjacent faces while protecting material boundaries and holes.
pub(super) fn patches(triangles: &[impl Borrow<Triangle>]) -> Vec<Vec<[f32; 3]>> {
    merge_patches(triangles, f64::INFINITY)
}

/// Keep near-vertical terrain in native triangles. `StudioMDL` can stall
/// when combining a steep merged polygon with a single ground support vertex.
pub(super) fn ground_patches(triangles: &[impl Borrow<Triangle>]) -> Vec<Vec<[f32; 3]>> {
    const MAX_MERGED_SLOPE: f64 = 6.;
    merge_patches(triangles, MAX_MERGED_SLOPE)
}

/// Coalesce adjacent faces up to the requested rise-to-run ratio.
#[allow(
    clippy::indexing_slicing,
    reason = "edge indices originate from the current polygon list"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the two merge phases share the same edge index and update loop"
)]
fn merge_patches(triangles: &[impl Borrow<Triangle>], max_slope: f64) -> Vec<Vec<[f32; 3]>> {
    let mut polygons: Vec<_> = triangles
        .iter()
        .map(|triangle| {
            Some(
                triangle
                    .borrow()
                    .vertices
                    .map(|vertex| Point(vertex.pos))
                    .to_vec(),
            )
        })
        .collect();
    let mut samples: Vec<_> = triangles
        .iter()
        .map(|triangle| {
            triangle
                .borrow()
                .vertices
                .map(|vertex| Point(vertex.pos))
                .to_vec()
        })
        .collect();
    let mut lookup = BTreeMap::new();
    for (index, polygon) in polygons.iter().enumerate() {
        if let Some(outline) = polygon.as_ref() {
            for (edge, (first, second)) in edges(outline).enumerate() {
                let _: bool = lookup
                    .entry((first.key(), second.key()))
                    .or_insert_with(BTreeSet::new)
                    .insert((index, edge));
            }
        }
    }
    let mut rectangles_only = true;
    loop {
        let mut neighbors = vec![None; polygons.len()];
        let mut removed = vec![false; polygons.len()];
        let mut any_merged = false;
        for (index, polygon) in polygons.iter().enumerate() {
            let Some(outline) = polygon.as_ref() else {
                continue;
            };
            if removed[index] {
                continue;
            }
            for (first, second) in edges(outline) {
                let Some(&(other, _)) = lookup
                    .get(&(second.key(), first.key()))
                    .and_then(BTreeSet::first)
                else {
                    continue;
                };
                if other <= index || removed[other] {
                    continue;
                }
                let Some(other_polygon) = polygons[other].as_ref() else {
                    continue;
                };
                let Some(joined) = boundary(outline, other_polygon) else {
                    continue;
                };
                let source = samples[index].iter().chain(&samples[other]).copied();
                if (!rectangles_only || flat_rectangle(&joined, source.clone()))
                    && mergeable(&joined, source, max_slope)
                {
                    neighbors[index] = Some((joined, other));
                    removed[other] = true;
                    any_merged = true;
                    break;
                }
            }
        }
        if !any_merged {
            if !rectangles_only {
                break;
            }
            rectangles_only = false;
            continue;
        }
        for (index, (polygon, (joined, remove))) in polygons
            .iter_mut()
            .zip(neighbors.into_iter().zip(removed))
            .enumerate()
        {
            if !remove && joined.is_none() {
                continue;
            }
            if let Some(previous) = polygon.take() {
                for (edge, (first, second)) in edges(&previous).enumerate() {
                    let key = (first.key(), second.key());
                    if let Entry::Occupied(mut entry) = lookup.entry(key) {
                        let _: bool = entry.get_mut().remove(&(index, edge));
                        if entry.get().is_empty() {
                            drop(entry.remove());
                        }
                    }
                }
            }
            if let Some((next, other)) = joined {
                let mut joined_samples = mem::take(&mut samples[other]);
                samples[index].append(&mut joined_samples);
                for (edge, (first, second)) in edges(&next).enumerate() {
                    let _: bool = lookup
                        .entry((first.key(), second.key()))
                        .or_default()
                        .insert((index, edge));
                }
                *polygon = Some(next);
            }
        }
    }
    merge_flat(&mut polygons, &samples);
    repartition_rectangles(&mut polygons);
    polygons
        .iter()
        .flatten()
        .map(|polygon| polygon.iter().map(|point| point.0).collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::Vertex;

    #[test]
    fn steep_ground_faces_keep_their_original_triangles() {
        let ground = |rise| {
            let [first, second, third, fourth] = [
                [0., 0., 0.],
                [44., 0., 0.],
                [44., 44., rise],
                [0., 44., rise],
            ];
            [[first, second, third], [first, third, fourth]].map(|face| Triangle {
                vertices: face.map(|pos| Vertex {
                    pos,
                    normal: [0., 0., 1.],
                    uv: [0.; 2],
                }),
                material: 0,
                water: false,
                underwater: false,
                overhead: false,
            })
        };
        assert_eq!(ground_patches(&ground(20.)).len(), 1);
        assert_eq!(ground_patches(&ground(332.)).len(), 2);
        assert_eq!(ground_patches(&ground(680.)).len(), 2);
        assert_eq!(patches(&ground(680.)).len(), 1);
    }

    #[test]
    #[allow(
        clippy::unwrap_used,
        reason = "the room and its entrances form valid rectangles"
    )]
    fn largest_first_keeps_a_room_with_two_offset_entrances_in_one_hull() {
        let strips = [
            Rectangle {
                axes: [[0, 1], [3, 5]],
            },
            Rectangle {
                axes: [[1, 3], [1, 7]],
            },
            Rectangle {
                axes: [[3, 6], [0, 7]],
            },
            Rectangle {
                axes: [[6, 9], [1, 7]],
            },
        ];
        for axis in [0_usize, 1] {
            assert_eq!(sweep_rectangles(&strips, axis).unwrap().len(), 4);
        }
        let repartitioned = largest_first(&strips).unwrap();
        assert_eq!(repartitioned.len(), 3);
        assert!(repartitioned
            .iter()
            .any(|rectangle| rectangle.axes == [[1, 9], [1, 7]]));
    }

    #[test]
    #[allow(
        clippy::unwrap_used,
        reason = "the non-overlapping sections form one T"
    )]
    fn rectangle_sweep_repartitions_a_t_without_filling_its_cutouts() {
        let strips = [
            Rectangle {
                axes: [[0, 2], [2, 4]],
            },
            Rectangle {
                axes: [[2, 4], [0, 4]],
            },
            Rectangle {
                axes: [[4, 6], [2, 4]],
            },
        ];
        let swept = sweep_rectangles(&strips, 1).unwrap();
        let footprints: Vec<_> = swept.into_iter().map(|rectangle| rectangle.axes).collect();
        assert_eq!(footprints, [[[2, 4], [0, 2]], [[0, 6], [2, 4]]]);
    }

    #[test]
    #[allow(clippy::unwrap_used, reason = "the two flat pieces should merge")]
    fn scaled_flat_strips_merge_despite_float_rounding() {
        let left = vec![
            Point([-87.04, 1044.48, 138.72]),
            Point([-435.2, 1044.48, 138.72]),
            Point([-391.68, 1000.96, 138.72]),
            Point([-87.04, 1000.96, 138.72]),
        ];
        let right = vec![
            Point([-87.04, 1000.96, 138.72]),
            Point([-391.68, 1000.96, 138.72]),
            Point([-348.16, 957.44, 138.72]),
            Point([-87.04, 957.44, 138.72]),
        ];
        let samples = [left.clone(), right.clone()];
        let mut polygons = [Some(left), Some(right)];
        merge_flat(&mut polygons, &samples);
        let [merged, removed] = polygons;
        assert_eq!(merged.unwrap().len(), 4);
        assert!(removed.is_none());
    }

    #[test]
    #[allow(clippy::unwrap_used, reason = "the two flat pieces should merge")]
    fn flat_patches_merge_across_differently_segmented_edges() {
        let left = vec![
            Point([0., 0., 8.]),
            Point([1., 0., 8.]),
            Point([1., 2., 8.]),
            Point([0., 2., 8.]),
        ];
        let right = vec![
            Point([1., 0., 8.]),
            Point([2., 0., 8.]),
            Point([2., 2., 8.]),
            Point([1., 2., 8.]),
            Point([1., 1., 8.]),
        ];
        assert!(boundary(&left, &right).is_none());
        let samples = [left.clone(), right.clone()];
        let mut polygons = [Some(left), Some(right)];
        merge_flat(&mut polygons, &samples);
        let [merged, removed] = polygons;
        assert_eq!(merged.unwrap().len(), 4);
        assert!(removed.is_none());
    }
}
