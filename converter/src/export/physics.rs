// SPDX-License-Identifier: AGPL-3.0-or-later
//! Merge adjoining terrain faces before baking convex collision.
use crate::region::Triangle;
use core::mem;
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

/// Remove vertices lying on a straight edge in the horizontal projection.
#[allow(clippy::float_arithmetic, reason = "projected collinearity")]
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
        .filter_map(|((prev, point), next)| {
            (turn(prev, point, next).abs() > 0.000_01_f64).then_some(point)
        })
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
fn within_height(mut points: impl Iterator<Item = Point>, basis: [Point; 3]) -> bool {
    let [a, b, c] = basis.map(|point| point.0.map(f64::from));
    let [ux, uy, uz] = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let [vx, vy, vz] = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let [nx, ny, nz] = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
    // Keep source vertices within one Source unit of the candidate plane.
    let tolerance = nz.abs();
    points.all(|point| {
        let [x, y, z] = point.0.map(f64::from);
        (nx * (x - a[0]) + ny * (y - a[1]) + nz * (z - a[2])).abs() <= tolerance
    })
}

/// Check convexity and bound the height error against all original vertices.
#[allow(clippy::float_arithmetic, reason = "compare planar turn directions")]
fn mergeable(points: &[Point], samples: impl Iterator<Item = Point>) -> bool {
    let mut vertices = BTreeSet::new();
    if !points.iter().all(|point| vertices.insert(point.key())) {
        return false;
    }
    let outline = corners(points);
    let &[first, second, third, ..] = outline.as_slice() else {
        return false;
    };
    if outline.len() > 12 || !within_height(samples, [first, second, third]) {
        return false;
    }
    let direction = turn(first, second, third).is_sign_positive();
    let convex = edges(&outline)
        .zip(outline.iter().copied().cycle().skip(2))
        .all(|((prev, point), next)| turn(prev, point, next).is_sign_positive() == direction);
    convex
}

/// Coalesce adjacent faces while protecting material boundaries and holes.
#[allow(
    clippy::indexing_slicing,
    reason = "edge indices originate from the current polygon list"
)]
pub(super) fn patches(triangles: &[Triangle]) -> Vec<Vec<[f32; 3]>> {
    let mut polygons: Vec<_> = triangles
        .iter()
        .map(|triangle| Some(triangle.vertices.map(|vertex| Point(vertex.pos)).to_vec()))
        .collect();
    let mut samples: Vec<_> = triangles
        .iter()
        .map(|triangle| triangle.vertices.map(|vertex| Point(vertex.pos)).to_vec())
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
                if mergeable(
                    &joined,
                    samples[index].iter().chain(&samples[other]).copied(),
                ) {
                    neighbors[index] = Some((joined, other));
                    removed[other] = true;
                    any_merged = true;
                    break;
                }
            }
        }
        if !any_merged {
            break;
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
    polygons
        .iter()
        .flatten()
        .map(|polygon| corners(polygon).into_iter().map(|point| point.0).collect())
        .collect()
}
