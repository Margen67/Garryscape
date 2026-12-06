// SPDX-License-Identifier: AGPL-3.0-or-later
//! Merge adjoining coplanar terrain faces before baking convex collision.
use crate::region::Triangle;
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

/// Trace the polygon boundary after removing the shared edge.
fn boundary(left: &[Point], left_edge: usize, right: &[Point], right_edge: usize) -> Vec<Point> {
    left.iter()
        .copied()
        .cycle()
        .skip(left_edge.saturating_add(1))
        .take(left.len())
        .chain(
            right
                .iter()
                .copied()
                .cycle()
                .skip(right_edge.saturating_add(2))
                .take(right.len().saturating_sub(2)),
        )
        .collect()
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
fn same_plane(points: &[Point], basis: [Point; 3]) -> bool {
    let [a, b, c] = basis.map(|point| point.0.map(f64::from));
    let [ux, uy, uz] = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let [vx, vy, vz] = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let [nx, ny, nz] = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
    let tolerance = nz.abs() * 0.001_f64;
    points.iter().all(|point| {
        let [x, y, z] = point.0.map(f64::from);
        (nx * (x - a[0]) + ny * (y - a[1]) + nz * (z - a[2])).abs() <= tolerance
    })
}

/// Check that removing an edge preserves one convex polygon on the original plane.
#[allow(clippy::float_arithmetic, reason = "compare planar turn directions")]
fn mergeable(points: &[Point]) -> bool {
    let mut vertices = BTreeSet::new();
    if !points.iter().all(|point| vertices.insert(point.key())) {
        return false;
    }
    let outline = corners(points);
    let &[first, second, third, ..] = outline.as_slice() else {
        return false;
    };
    if outline.len() > 12 || !same_plane(points, [first, second, third]) {
        return false;
    }
    let direction = turn(first, second, third).is_sign_positive();
    let convex = edges(&outline)
        .zip(outline.iter().copied().cycle().skip(2))
        .all(|((prev, point), next)| turn(prev, point, next).is_sign_positive() == direction);
    convex
}

/// Coalesce adjacent faces without changing material boundaries, terrain height, or holes.
#[allow(
    clippy::indexing_slicing,
    reason = "edge indices originate from the current polygon list"
)]
pub(super) fn patches(triangles: &[Triangle]) -> Vec<Vec<[f32; 3]>> {
    let mut polygons: Vec<_> = triangles
        .iter()
        .map(|triangle| Some(triangle.vertices.map(|vertex| Point(vertex.pos)).to_vec()))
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
            for (edge, (first, second)) in edges(outline).enumerate() {
                let Some(&(other, other_edge)) = lookup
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
                let joined = boundary(outline, edge, other_polygon, other_edge);
                if mergeable(&joined) {
                    neighbors[index] = Some(joined);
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
            if let Some(next) = joined {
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
