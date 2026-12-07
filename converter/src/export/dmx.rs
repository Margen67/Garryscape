// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source model-1/keyvalues2 DMX, one mesh per input. Several QC bodies still
//! compile into ONE MDL. This avoids `StudioMDL`'s fragile large-DMX mesh importer.
use crate::{
    region::{Triangle, Vertex},
    scenery::{CollisionComplexity, CollisionProfile, ProfileAxis},
};
use anyhow::{Context as _, Result};
use core::{
    array,
    f32::consts::{FRAC_1_SQRT_2, TAU},
    fmt::Write as _,
    iter,
    num::NonZeroUsize,
};
use std::{collections::BTreeMap, fs, path::Path};
/// Lowest allowed triangle count per DMX body.
pub(crate) const MIN_TRIANGLES: usize = 2400;
/// Highest allowed and default triangle count per DMX body.
pub(crate) const MAX_TRIANGLES: NonZeroUsize = NonZeroUsize::new(10316).unwrap();
/// Keyvalues2 model-format DMX text builder.
struct Dmx {
    /// Accumulated DMX document.
    text: String,
    /// Body number used to keep element IDs unique.
    body: usize,
}
#[allow(clippy::unwrap_used, reason = "fmt::Write for String is infallible")]
impl Dmx {
    /// Generate a deterministic element UUID scoped to this body.
    fn uid(&self, i: usize) -> String {
        format!("00000000-0000-0000-{:04x}-{i:012x}", self.body)
    }
    /// Open a typed DMX element.
    fn begin(&mut self, kind: &str, id: usize, name: &str) {
        let uid = self.uid(id);
        writeln!(
            self.text,
            "\"{kind}\"\n{{\n\"id\" \"elementid\" \"{uid}\"\n\"name\" \"string\" \"{name}\""
        )
        .unwrap();
    }
    /// Append a typed scalar field.
    fn field(&mut self, key: &str, kind: &str, value: &str) {
        writeln!(self.text, "\"{key}\" \"{kind}\" \"{value}\"").unwrap();
    }
    /// Append a reference to another element.
    fn reference(&mut self, key: &str, id: usize) {
        self.field(key, "element", &self.uid(id));
    }
    /// Append an array of element references.
    fn refs(&mut self, key: &str, ids: &[usize]) {
        writeln!(self.text, "\"{key}\" \"element_array\"\n[").unwrap();
        for (i, id) in ids.iter().enumerate() {
            let uid = self.uid(*id);
            writeln!(
                self.text,
                "\"element\" \"{uid}\"{}",
                if i.saturating_add(1) < ids.len() {
                    ","
                } else {
                    ""
                }
            )
            .unwrap();
        }
        self.text.push_str("]\n");
    }
    /// Close the current DMX element.
    fn end(&mut self) {
        self.text.push_str("}\n");
    }
    /// Write an identity position/orientation transform.
    fn transform(&mut self, id: usize, name: &str) {
        self.begin("DmeTransform", id, name);
        self.field("position", "vector3", "0 0 0");
        self.field("orientation", "quaternion", "0 0 0 1");
        self.end();
    }
    /// Append a typed DMX array.
    #[allow(
        clippy::shadow_reuse,
        reason = "local rebinding records successive numeric representations"
    )]
    #[allow(
        clippy::min_ident_chars,
        reason = "retain coordinate and channel notation shared with the native reference algorithm"
    )]
    fn array(&mut self, name: &str, kind: &str, values: impl IntoIterator<Item = String>) {
        writeln!(self.text, "\"{name}\" \"{kind}_array\"\n[").unwrap();
        let mut values = values.into_iter().peekable();
        while let Some(v) = values.next() {
            writeln!(
                self.text,
                "\"{v}\"{}",
                if values.peek().is_some() { "," } else { "" }
            )
            .unwrap();
        }
        self.text.push_str("]\n");
    }
}
/// Serialize native triangles as a root-bound DMX mesh body.
pub(crate) fn body(triangles: &[Triangle], number: usize) -> String {
    named_body(triangles, number, &[], false)
}

/// Write a DMX body with explicit material names.
fn named_body(triangles: &[Triangle], number: usize, names: &[String], weld: bool) -> String {
    let mut faces = BTreeMap::<usize, Vec<_>>::new();
    let mut vertices = Vec::new();
    let mut vertex_indices = BTreeMap::new();
    for triangle in triangles {
        let indices = triangle.vertices.map(|vertex| {
            if weld {
                let key = (
                    triangle.material,
                    vertex.pos.map(f32::to_bits),
                    vertex.normal.map(f32::to_bits),
                    vertex.uv.map(f32::to_bits),
                );
                *vertex_indices.entry(key).or_insert_with(|| {
                    let index = vertices.len();
                    vertices.push(vertex);
                    index
                })
            } else {
                let index = vertices.len();
                vertices.push(vertex);
                index
            }
        });
        faces.entry(triangle.material).or_default().push(indices);
    }
    mesh_body(&vertices, &faces, number, names)
}

/// Write an indexed DMX mesh with all vertices bound to the root.
#[allow(
    clippy::too_many_lines,
    reason = "keep native opcode dispatch and ordered conversion stages together"
)]
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
#[allow(
    clippy::absolute_paths,
    reason = "qualified names identify the format or IO operation directly"
)]
fn mesh_body(
    verts: &[Vertex],
    faces: &BTreeMap<usize, Vec<[usize; 3]>>,
    number: usize,
    names: &[String],
) -> String {
    let mut d = Dmx {
        text: "<!-- dmx encoding keyvalues2 1 format model 1 -->\n".into(),
        body: number,
    };
    d.begin("DmElement", 1, "root");
    d.reference("skeleton", 2);
    d.reference("model", 2);
    d.end();
    d.begin("DmeModel", 2, "reference");
    d.reference("transform", 3);
    d.refs("children", &[1000, 5]);
    d.refs("jointTransforms", &[1001, 6]);
    d.refs("baseStates", &[4]);
    d.end();
    d.transform(3, "model_transform");
    d.begin("DmeTransformList", 4, "bind");
    d.refs("transforms", &[1002, 8]);
    d.end();
    d.begin("DmeJoint", 1000, "terrain_root");
    d.reference("transform", 1001);
    d.refs("children", &[]);
    d.end();
    d.transform(1001, "terrain_root");
    d.transform(1002, "terrain_root");
    d.begin("DmeDag", 5, "terrain");
    d.reference("transform", 6);
    d.reference("shape", 7);
    d.end();
    d.transform(6, "mesh_transform");
    d.transform(8, "mesh_transform");
    d.begin("DmeMesh", 7, "terrain");
    d.field("visible", "bool", "1");
    d.reference("bindState", 9);
    d.reference("currentState", 9);
    d.refs("baseStates", &[9]);
    d.refs(
        "faceSets",
        &faces
            .keys()
            .map(|index| 20_usize.saturating_add(index.saturating_mul(2)))
            .collect::<Vec<_>>(),
    );
    d.end();
    let count = verts.len();
    d.begin("DmeVertexData", 9, "bind");
    d.array(
        "vertexFormat",
        "string",
        [
            "positions",
            "normals",
            "textureCoordinates",
            "jointWeights",
            "jointIndices",
        ]
        .map(str::to_owned),
    );
    d.field("flipVCoordinates", "bool", "0");
    d.field("jointCount", "int", "1");
    d.array(
        "positions",
        "vector3",
        verts
            .iter()
            .map(|v| format!("{} {} {}", v.pos[0], v.pos[1], v.pos[2])),
    );
    d.array("positionsIndices", "int", (0..count).map(|i| i.to_string()));
    d.array(
        "normals",
        "vector3",
        verts
            .iter()
            .map(|v| format!("{} {} {}", v.normal[0], v.normal[1], v.normal[2])),
    );
    d.array("normalsIndices", "int", (0..count).map(|i| i.to_string()));
    d.array(
        "textureCoordinates",
        "vector2",
        verts.iter().map(|v| format!("{} {}", v.uv[0], v.uv[1])),
    );
    d.array(
        "textureCoordinatesIndices",
        "int",
        (0..count).map(|i| i.to_string()),
    );
    d.array(
        "jointWeights",
        "float",
        iter::repeat_with(|| "1".into()).take(count),
    );
    d.array(
        "jointIndices",
        "int",
        iter::repeat_with(|| "0".into()).take(count),
    );
    d.end();
    for (material, indices) in faces {
        let base = 20_usize.saturating_add(material.saturating_mul(2));
        let name = names
            .get(*material)
            .cloned()
            .unwrap_or_else(|| material.to_string());
        d.begin("DmeFaceSet", base, &name);
        d.reference("material", base.saturating_add(1));
        d.array(
            "faces",
            "int",
            indices.iter().flat_map(|&[a, b, c]| {
                [a.to_string(), b.to_string(), c.to_string(), "-1".to_owned()]
            }),
        );
        d.end();
        d.begin("DmeMaterial", base.saturating_add(1), &name);
        d.field("mtlName", "string", &name);
        d.end();
    }
    d.text
}
/// Bake ground patches with one support vertex and overhead patches with a flat underside.
#[allow(
    clippy::float_arithmetic,
    clippy::arithmetic_side_effects,
    reason = "construct convex hull support points in Source units"
)]
fn collision_body(
    ground: &[Vec<[f32; 3]>],
    overhead: &[Vec<[f32; 3]>],
) -> (String, super::collision::CollisionCounts) {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let vertex = |pos| Vertex {
        pos,
        normal: [0., 0., 1.],
        uv: [0., 0.],
    };
    for (polygon, ceiling) in ground
        .iter()
        .map(|polygon| (polygon, false))
        .chain(overhead.iter().map(|polygon| (polygon, true)))
    {
        let start = vertices.len();
        vertices.extend(polygon.iter().copied().map(vertex));
        let bottom = vertices.len();
        if ceiling {
            // Thinner flat hulls lost their lower corners in the compiled VPhysics mesh.
            const MIN_CEILING_THICKNESS: f32 = 0.5;
            let (lowest, highest) = polygon.iter().fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(low, high), &[_, _, height]| (low.min(height), high.max(height)),
            );
            let underside = lowest.min(highest - MIN_CEILING_THICKNESS);
            vertices.extend(polygon.iter().map(|&[x, y, _]| vertex([x, y, underside])));
        } else {
            let mut center = [0.; 3];
            let mut count = 0_f32;
            for &pos in polygon {
                for (sum, coord) in center.iter_mut().zip(pos) {
                    *sum += coord;
                }
                count += 1.;
            }
            let [x, y, z] = center.map(|sum| sum / count);
            vertices.push(vertex([x, y, z - 8.]));
        }
        // The connecting triangle lets StudioMDL group every vertex into this hull.
        faces.push([start, bottom, start.saturating_add(1)]);
        for corner in 1..polygon.len().saturating_sub(1) {
            let next = corner.saturating_add(1);
            faces.push([
                start,
                start.saturating_add(corner),
                start.saturating_add(next),
            ]);
        }
        if ceiling {
            for corner in 1..polygon.len().saturating_sub(1) {
                let next = corner.saturating_add(1);
                faces.push([
                    bottom,
                    bottom.saturating_add(next),
                    bottom.saturating_add(corner),
                ]);
            }
        }
    }
    let counts = super::collision::CollisionCounts {
        vertices: vertices.len(),
        triangles: faces.len(),
    };
    (
        mesh_body(&vertices, &BTreeMap::from([(0, faces)]), 0, &[]),
        counts,
    )
}

/// Use the actual silhouette for small, adequately thick scenery pieces.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::indexing_slicing,
    reason = "measure perpendicular thickness against a model face"
)]
fn use_scenery_hull(triangles: &[Triangle]) -> bool {
    let Some(first) = triangles.first() else {
        return false;
    };
    if triangles.len() > 128 {
        return false;
    }
    let first_vertex = first.vertices[0];
    let (pos, normal) = (first_vertex.pos, first_vertex.normal);
    let (low, high) = triangles
        .iter()
        .flat_map(|triangle| triangle.vertices)
        .fold((0_f32, 0_f32), |(low, high), vertex| {
            let distance = vertex
                .pos
                .into_iter()
                .zip(pos)
                .zip(normal)
                .map(|((point, origin), axis)| (point - origin) * axis)
                .sum::<f32>();
            (low.min(distance), high.max(distance))
        });
    high - low >= 1.
}

/// Measure the area of a convex polygon in its projection plane.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::min_ident_chars,
    reason = "use the shoelace formula for a projected polygon"
)]
fn projected_area(polygon: &[[f32; 3]]) -> f32 {
    polygon
        .iter()
        .zip(polygon.iter().cycle().skip(1))
        .map(|(&[x, y, _], &[next_x, next_y, _])| x * next_y - y * next_x)
        .sum::<f32>()
        .abs()
        * 0.5
}

/// Build independent solid slabs so a wood frame does not fill its glass opening.
#[allow(
    clippy::float_arithmetic,
    clippy::default_numeric_fallback,
    clippy::arithmetic_side_effects,
    clippy::min_ident_chars,
    clippy::many_single_char_names,
    clippy::indexing_slicing,
    reason = "project and extrude collision facets along coordinate axes"
)]
fn panel_collision(
    triangles: &[Triangle],
    merge: bool,
) -> (String, super::collision::CollisionCounts, usize) {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for triangle in triangles {
        let normal = triangle.vertices.first().map_or([0.; 3], |v| v.normal);
        let [x, y, z] = normal.map(f32::abs);
        let axis = if x >= y && x >= z {
            0
        } else if y >= z {
            1
        } else {
            2
        };
        let offset = match axis {
            0 => x,
            1 => y,
            _ => z,
        };
        let sign = match axis {
            0 => normal[0],
            1 => normal[1],
            _ => normal[2],
        }
        .is_sign_positive();
        let mut projected = triangle.clone();
        for vertex in &mut projected.vertices {
            let [px, py, pz] = vertex.pos;
            vertex.pos = match axis {
                0 => [py, pz, px],
                1 => [pz, px, py],
                _ => [px, py, pz],
            };
        }
        if offset > 0. {
            groups.entry((axis, sign)).or_default().push(projected);
        }
    }

    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let mut pieces = 0_usize;
    for ((axis, positive), group) in groups {
        let polygons = if merge {
            super::physics::patches(&group)
        } else {
            group
                .iter()
                .map(|triangle| triangle.vertices.map(|vertex| vertex.pos).to_vec())
                .collect()
        };
        for polygon in polygons {
            if merge && projected_area(&polygon) < 18. {
                continue;
            }
            let count = polygon.len();
            let base = vertices.len();
            let thickness = if positive { -1. } else { 1. };
            for depth in [0., thickness] {
                vertices.extend(polygon.iter().map(|&[x, y, z]| Vertex {
                    pos: match axis {
                        0 => [z + depth, x, y],
                        1 => [y, z + depth, x],
                        _ => [x, y, z + depth],
                    },
                    normal: [0., 0., 1.],
                    uv: [0.; 2],
                }));
            }
            for corner in 1..count.saturating_sub(1) {
                faces.push([base, base + corner, base + corner + 1]);
                faces.push([
                    base + count,
                    base + count + corner + 1,
                    base + count + corner,
                ]);
            }
            for corner in 0..count {
                let current = base + corner;
                let next = if corner + 1 == count {
                    base
                } else {
                    current + 1
                };
                faces.push([current, current + count, next]);
                faces.push([next, current + count, next + count]);
            }
            pieces = pieces.saturating_add(1);
        }
    }
    let counts = super::collision::CollisionCounts {
        vertices: vertices.len(),
        triangles: faces.len(),
    };
    (
        mesh_body(&vertices, &BTreeMap::from([(0, faces)]), 0, &[]),
        counts,
        pieces,
    )
}

/// Clip a polygon to the requested half of an axis-aligned plane.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::suboptimal_flops,
    reason = "interpolate clipped mesh edges in profile space"
)]
fn clip_profile(polygon: &[[f32; 3]], axis: usize, limit: f32, lower: bool) -> Vec<[f32; 3]> {
    let inside = |point: [f32; 3]| {
        if lower {
            point[axis] >= limit
        } else {
            point[axis] <= limit
        }
    };
    let mut clipped = Vec::new();
    for (&first, &second) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        if inside(first) {
            clipped.push(first);
        }
        if inside(first) != inside(second) {
            let fraction = (limit - first[axis]) / (second[axis] - first[axis]);
            let mut point = array::from_fn(|index| {
                fraction.mul_add(second[index] - first[index], first[index])
            });
            point[axis] = limit;
            clipped.push(point);
        }
    }
    clipped
}

/// Find coordinate bounds for the retained section of the render mesh.
fn profile_bounds(points: impl Iterator<Item = [f32; 3]>) -> [[f32; 2]; 3] {
    points.fold(
        [[f32::INFINITY, f32::NEG_INFINITY]; 3],
        |mut bounds, point| {
            for (range, coordinate) in bounds.iter_mut().zip(point) {
                let [low, high] = *range;
                *range = [low.min(coordinate), high.max(coordinate)];
            }
            bounds
        },
    )
}

/// Fit at most one eight-vertex prism to each coarse segment of a wall or support.
#[allow(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::min_ident_chars,
    clippy::suboptimal_flops,
    clippy::too_many_lines,
    clippy::arithmetic_side_effects,
    reason = "project, clip and fit convex hulls using model-space coordinates"
)]
fn profile_collision(
    triangles: &[Triangle],
    profile: CollisionProfile,
    mirrored: bool,
    budget: usize,
) -> Result<(String, super::collision::CollisionCounts, usize)> {
    let sections = profile.sections.get();
    if let Some(cut) = profile.first_cut {
        anyhow::ensure!(sections == 2 && (0. .. 1.).contains(&cut),
            "An explicit collision profile cut requires two sections and a fraction between zero and one");
    }
    anyhow::ensure!(
        sections <= budget,
        "Collision profile exceeds its hull budget"
    );
    let diagonal = FRAC_1_SQRT_2;
    let [cos, sin] = match (profile.axis, mirrored) {
        (ProfileAxis::East | ProfileAxis::Vertical, _) => [1., 0.],
        (ProfileAxis::North, false) => [0., 1.],
        (ProfileAxis::North, true) => [0., -1.],
        (ProfileAxis::Diagonal, false) | (ProfileAxis::ReverseDiagonal, true) => {
            [diagonal, diagonal]
        }
        (ProfileAxis::ReverseDiagonal, false) | (ProfileAxis::Diagonal, true) => {
            [diagonal, -diagonal]
        }
    };
    let vertical = matches!(profile.axis, ProfileAxis::Vertical);
    let projected: Vec<_> = triangles
        .iter()
        .map(|face| {
            face.vertices.map(|vertex| {
                let [x, y, z] = vertex.pos;
                if vertical {
                    [z, x, y]
                } else {
                    [x.mul_add(cos, y * sin), y.mul_add(cos, -x * sin), z]
                }
            })
        })
        .collect();
    let [[_, _], [near, far], [_, top]] = profile_bounds(projected.iter().flatten().copied());
    let incline = if profile.ramp {
        let mut tread_centers: Vec<_> = triangles
            .iter()
            .zip(&projected)
            .filter(|entry| entry.0.vertices[0].normal[2] > 0.99)
            .flat_map(|(_, points)| points)
            .collect();
        tread_centers.sort_by(|left, right| left[2].total_cmp(&right[2]));
        let first = tread_centers
            .first()
            .context("Ramp has no walkable treads")?;
        let last = tread_centers
            .last()
            .context("Ramp has no walkable treads")?;
        let mean_at = |height: f32| {
            let (sum, count) = tread_centers
                .iter()
                .filter(|p| (p[2] - height).abs() < 0.01)
                .fold((0., 0.), |(sum, count), point| (sum + point[0], count + 1.));
            sum / count
        };
        let start = mean_at(first[2]);
        let run = mean_at(last[2]) - start;
        anyhow::ensure!(
            run.abs() > 1.,
            "Ramp treads have no longitudinal separation"
        );
        Some((start, first[2], (last[2] - first[2]) / run))
    } else {
        None
    };
    // Split off the thin outward facade before fitting the wider ribs behind it.
    let bands = if profile.split_facade && far - near > 5. {
        let cut = if mirrored { far - 2. } else { near + 2. };
        vec![[near, cut], [cut, far]]
    } else {
        vec![[near, far]]
    };

    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let mut pieces = 0_usize;
    for [begin, end] in bands {
        let band: Vec<_> = projected
            .iter()
            .map(|polygon| {
                let clipped = clip_profile(polygon, 1, begin, true);
                clip_profile(&clipped, 1, end, false)
            })
            .filter(|polygon| polygon.len() >= 3)
            .collect();
        let [[left, right], _, _] = profile_bounds(band.iter().flatten().copied());
        if !left.is_finite() || right - left < 0.05 {
            continue;
        }
        let edges: Vec<_> = profile.first_cut.map_or_else(
            || {
                let width = (right - left) / sections as f32;
                (0..sections)
                    .map(|index| width.mul_add(index as f32, left))
                    .chain(iter::once(right))
                    .collect()
            },
            |cut| vec![left, (right - left).mul_add(cut, left), right],
        );
        for &[section_start, section_finish] in edges.array_windows::<2>() {
            let cell: Vec<_> = band
                .iter()
                .flat_map(|polygon| {
                    let clipped = clip_profile(polygon, 0, section_start, true);
                    clip_profile(&clipped, 0, section_finish, false)
                })
                .collect();
            let [[start, finish], [front, far_edge], _] = profile_bounds(cell.iter().copied());
            if !start.is_finite() || finish - start < 0.05 {
                continue;
            }
            let back = far_edge.max(front + 1.5);
            let [start_z, finish_z] = [start, finish].map(|edge| {
                profile_bounds(
                    cell.iter()
                        .copied()
                        .filter(|point| (point[0] - edge).abs() < 0.01),
                )[2]
            });
            let [bottom_start, top_start] = start_z;
            let [bottom_finish, top_finish] = finish_z;
            let (high_start, high_finish) = match incline {
                Some((origin, elevation, grade)) => (
                    grade.mul_add(start - origin, elevation).min(top),
                    grade.mul_add(finish - origin, elevation).min(top),
                ),
                None if profile.flat_top => {
                    let [_, highest] = profile_bounds(cell.iter().copied())[2];
                    (highest, highest)
                }
                None => (top_start, top_finish),
            };
            // Allow for steep slopes when measuring the thickness normal to the top.
            let slope = (high_finish - high_start) / (finish - start);
            let minimum_depth = slope.hypot(1.) * 1.25;
            let low_start = bottom_start.min(high_start - minimum_depth);
            let low_finish = bottom_finish.min(high_finish - minimum_depth);
            let base = vertices.len();
            let bevel = profile
                .bevel
                .unwrap_or_default()
                .min((finish - start) * 0.25)
                .min((back - front) * 0.25);
            let ring = if bevel > 0. {
                vec![
                    [start + bevel, front],
                    [finish - bevel, front],
                    [finish, front + bevel],
                    [finish, back - bevel],
                    [finish - bevel, back],
                    [start + bevel, back],
                    [start, back - bevel],
                    [start, front + bevel],
                ]
            } else {
                vec![
                    [start, front],
                    [finish, front],
                    [finish, back],
                    [start, back],
                ]
            };
            let ring_size = ring.len();
            for [low, high] in [[low_start, low_finish], [high_start, high_finish]] {
                vertices.extend(ring.iter().map(|&[x, y]| {
                    let z = ((x - start) / (finish - start)).mul_add(high - low, low);
                    Vertex {
                        pos: if vertical {
                            [y, z, x]
                        } else {
                            [x.mul_add(cos, -y * sin), y.mul_add(cos, x * sin), z]
                        },
                        normal: [0., 0., 1.],
                        uv: [0.; 2],
                    }
                }));
            }
            let upper = base + ring_size;
            for index in 1..ring_size - 1 {
                faces.push([base, base + index + 1, base + index]);
                faces.push([upper, upper + index, upper + index + 1]);
            }
            for (index, next) in (0..ring_size).zip((0..ring_size).cycle().skip(1)) {
                faces.push([base + index, base + next, upper + next]);
                faces.push([base + index, upper + next, upper + index]);
            }
            pieces = pieces.saturating_add(1);
        }
    }
    anyhow::ensure!(
        pieces <= budget,
        "Collision profile needs {pieces} hulls, over budget {budget}"
    );
    let counts = super::collision::CollisionCounts {
        vertices: vertices.len(),
        triangles: faces.len(),
    };
    Ok((
        mesh_body(&vertices, &BTreeMap::from([(0, faces)]), 0, &[]),
        counts,
        pieces,
    ))
}

/// Baked motion used by one scenery material group.
#[derive(Clone, Copy)]
pub(super) enum EffectMotion {
    /// The fountain's central jet.
    Jet,
    /// Small water droplets at the top of the fountain.
    Spray,
    /// A candle or torch flame attached to a stationary frame.
    Flame,
}

impl EffectMotion {
    /// Sample the native-axis displacement and heading in one animation frame.
    #[allow(clippy::float_arithmetic, reason = "sample the effect trajectory")]
    pub(super) fn sample(self, frame: u8) -> (f32, f32, f32, f32) {
        let cycle = f32::from(frame) / 24.;
        let phase = cycle * TAU;
        match self {
            Self::Jet => (
                0.45 * phase.sin(),
                0.45 * phase.cos(),
                2.2 * phase.sin(),
                0.1 * phase.sin(),
            ),
            Self::Spray => (
                2. * phase.sin(),
                1.6 * phase.sin(),
                (48. * cycle).mul_add(1. - cycle, 65.),
                0.5 * phase.sin(),
            ),
            Self::Flame => (
                1.4 * (phase * 3.).sin(),
                1.2 * (phase * 2.).sin(),
                2.4 * (phase * 4.).sin(),
                0.,
            ),
        }
    }
}

/// Cancel the compiler's default root yaw for SMDs already in Source model space.
pub(super) const EFFECT_SEQUENCE: &str =
    "$sequence idle \"effect.smd\" rotate -90 fps 24 loop ACT_IDLE 1\n";

/// Bake a looping two-bone Source animation for the moving part of an effect.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::suboptimal_flops,
    reason = "sample the effect trajectory and write Source SMD vertices"
)]
fn write_effect_animation(
    source: &Path,
    qc: &mut String,
    triangles: &[Triangle],
    names: &[String],
    effect: EffectMotion,
    materials: &[usize],
) -> Result<()> {
    const HEADER: &str = "version 1\nnodes\n0 \"terrain_root\" -1\n1 \"effect\" 0\nend\nskeleton\n";
    const REST: &str = "0 0 0 0 0 0 0\n1 0 0 0 0 0 0\n";
    let mut reference = format!("{HEADER}time 0\n{REST}end\ntriangles\n");
    for triangle in triangles {
        let bone = usize::from(materials.contains(&triangle.material));
        writeln!(reference, "{}", names[triangle.material])?;
        // StudioMDL rotates DMX into Source space. SMD is already in Source space.
        for vertex in triangle.vertices {
            let [east, north, height] = vertex.pos;
            let [nx, ny, nz] = vertex.normal;
            let [tex_u, tex_v] = vertex.uv;
            writeln!(
                reference,
                "{bone} {} {east} {height} {} {nx} {nz} {tex_u} {}",
                -north,
                -ny,
                1. - tex_v
            )?;
        }
    }
    reference.push_str("end\n");
    fs::write(source.join("reference_0.smd"), reference)?;
    let mut motion = HEADER.to_owned();
    for frame in 0_u8..=24 {
        let (east, north, height, heading) = effect.sample(frame);
        writeln!(
            motion,
            "time {frame}\n0 0 0 0 0 0 0\n1 {} {east} {height} 0 0 {heading}",
            -north
        )?;
    }
    motion.push_str("end\n");
    fs::write(source.join("effect.smd"), motion)?;
    qc.push_str("$body scenery_0 \"reference_0.smd\"\n");
    qc.push_str(EFFECT_SEQUENCE);
    Ok(())
}

/// Write static scenery assets and a single convex blocking proxy when applicable.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::min_ident_chars,
    reason = "export parameters and bounds apply to one static model"
)]
pub(super) fn write_scenery(
    triangles: &[Triangle],
    collision_triangles: &[Triangle],
    names: &[String],
    source: &Path,
    path: &str,
    stem: &str,
    surface: &str,
    solid: bool,
    complexity: CollisionComplexity,
    max_pieces: Option<usize>,
    animation: Option<(EffectMotion, &[usize])>,
    profile: Option<(CollisionProfile, bool)>,
    max_triangles: NonZeroUsize,
) -> Result<()> {
    let mut qc = format!(
        "$modelname \"garryscape/{path}/{stem}.mdl\"\n$cdmaterials \"models/garryscape/{path}/\"\n$surfaceprop {surface}\n"
    );
    if let Some((effect, materials)) = animation {
        write_effect_animation(source, &mut qc, triangles, names, effect, materials)?;
    } else {
        qc.push_str("$staticprop\n");
        for (index, chunk) in triangles.chunks(max_triangles.get()).enumerate() {
            fs::write(
                source.join(format!("reference_{index}.dmx")),
                named_body(chunk, index, names, true),
            )?;
            writeln!(qc, "$body scenery_{index} \"reference_{index}.dmx\"")?;
        }
        qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
    }
    if solid {
        let shell = complexity == CollisionComplexity::Shell;
        let panels = complexity == CollisionComplexity::Panels || shell;
        let limit = max_pieces.unwrap_or(if panels { 320 } else { 64 });
        let stair_without_rails = complexity == CollisionComplexity::LevelTreads;
        let treads = if complexity == CollisionComplexity::Treads || stair_without_rails {
            let walkable: Vec<_> = collision_triangles
                .iter()
                .filter(|face| {
                    if face.vertices[0].normal[2] <= 0.9 {
                        return false;
                    }
                    let [first, second, third] = face.vertices.map(|vertex| vertex.pos[2]);
                    // The curved staircase has sloped rails and level steps.
                    !stair_without_rails
                        || ((first - second).abs() < 0.001 && (first - third).abs() < 0.001)
                })
                .cloned()
                .collect();
            let mut patches = super::physics::patches(&walkable);
            if stair_without_rails {
                patches.retain(|polygon| projected_area(polygon) >= 24.);
            }
            patches
        } else {
            Vec::new()
        };
        anyhow::ensure!(
            treads.len() <= limit,
            "Model {path}/{stem} needs {} collision pieces, over its budget of {limit}",
            treads.len()
        );
        let stepped_collision = !treads.is_empty();
        let profiled = complexity == CollisionComplexity::Profile;
        if profiled {
            let (settings, mirrored) = profile
                .ok_or_else(|| anyhow::anyhow!("Missing collision profile for {path}/{stem}"))?;
            let (body, counts, pieces) =
                profile_collision(collision_triangles, settings, mirrored, limit)?;
            anyhow::ensure!(pieces != 0, "Empty collision profile for {path}/{stem}");
            counts.check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(source.join("collision.dmx"), body)?;
        } else if panels {
            let (body, counts, pieces) = panel_collision(collision_triangles, shell);
            anyhow::ensure!(
                pieces <= limit,
                "Model {path}/{stem} needs {pieces} collision pieces, over its budget of {limit}"
            );
            counts.check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(source.join("collision.dmx"), body)?;
        } else if stepped_collision {
            let (body, counts) = collision_body(&[], &treads);
            counts.check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(source.join("collision.dmx"), body)?;
        } else if complexity == CollisionComplexity::Auto && use_scenery_hull(collision_triangles) {
            // StudioMDL builds one convex hull around the model's own points.
            let vertices = collision_triangles.len().saturating_mul(3);
            super::collision::CollisionCounts {
                vertices,
                triangles: collision_triangles.len(),
            }
            .check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(
                source.join("collision.dmx"),
                named_body(collision_triangles, 0, &[], true),
            )?;
        } else {
            let mut mins = [f32::INFINITY; 3];
            let mut maxs = [f32::NEG_INFINITY; 3];
            for point in collision_triangles
                .iter()
                .flat_map(|triangle| triangle.vertices)
            {
                for ((min, max), value) in mins.iter_mut().zip(&mut maxs).zip(point.pos) {
                    *min = min.min(value);
                    *max = max.max(value);
                }
            }
            for (lo, hi) in mins.iter_mut().zip(&mut maxs) {
                if *hi - *lo < 2. {
                    *lo -= 1.;
                    *hi += 1.;
                }
            }
            let [min_x, min_y, min_z] = mins;
            let [max_x, max_y, max_z] = maxs;
            let vertices = [
                [min_x, min_y, min_z],
                [max_x, min_y, min_z],
                [max_x, max_y, min_z],
                [min_x, max_y, min_z],
                [min_x, min_y, max_z],
                [max_x, min_y, max_z],
                [max_x, max_y, max_z],
                [min_x, max_y, max_z],
            ]
            .map(|pos| Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0., 0.],
            });
            let faces = vec![
                [0, 2, 1],
                [0, 3, 2],
                [4, 5, 6],
                [4, 6, 7],
                [0, 1, 5],
                [0, 5, 4],
                [1, 2, 6],
                [1, 6, 5],
                [2, 3, 7],
                [2, 7, 6],
                [3, 0, 4],
                [3, 4, 7],
            ];
            super::collision::CollisionCounts {
                vertices: vertices.len(),
                triangles: faces.len(),
            }
            .check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(
                source.join("collision.dmx"),
                mesh_body(&vertices, &BTreeMap::from([(0, faces)]), 0, &[]),
            )?;
        }
        if panels || stepped_collision || profiled {
            writeln!(
                qc,
                "$collisionmodel \"collision.dmx\" {{ $concave $weldposition -1 $maxconvexpieces {limit} }}"
            )?;
        } else {
            qc.push_str("$collisionmodel \"collision.dmx\" { }\n");
        }
    }
    fs::write(source.join("model.qc"), qc)?;
    Ok(())
}

/// Write DMX mesh bodies and the QC that compiles them into one model.
#[allow(
    clippy::float_arithmetic,
    reason = "reverse normals for visible ceiling undersides"
)]
pub(super) fn write(
    triangles: &[Triangle],
    source: &Path,
    region_path: &str,
    surface_prop: &str,
    max_triangles: NonZeroUsize,
) -> Result<super::collision::CollisionCounts> {
    let mut qc=format!("$modelname \"garryscape/{region_path}/{surface_prop}.mdl\"\n$cdmaterials \"models/garryscape/{region_path}/\"\n$staticprop\n$surfaceprop {surface_prop}\n");
    if surface_prop == "water" {
        qc.push_str("$mostlyopaque\n");
    }
    let mut underside = Vec::new();
    underside.extend(
        triangles
            .iter()
            .filter(|triangle| triangle.overhead)
            .cloned()
            .map(|mut triangle| {
                triangle.vertices.swap(1, 2);
                for vertex in &mut triangle.vertices {
                    vertex.normal = vertex.normal.map(|axis| -axis);
                }
                triangle
            }),
    );
    let bodies = triangles.chunks(max_triangles.get());
    let body_count = bodies.len();
    for (i, chunk) in bodies.enumerate() {
        fs::write(source.join(format!("reference_{i}.dmx")), body(chunk, i))?;
        writeln!(qc, "$body terrain_{i} \"reference_{i}.dmx\"")?;
    }
    qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
    for (index, chunk) in underside.chunks(max_triangles.get()).enumerate() {
        let body_index = body_count.saturating_add(index);
        fs::write(
            source.join(format!("underside_{index}.dmx")),
            body(chunk, body_index),
        )?;
        writeln!(qc, "$body underside_{index} \"underside_{index}.dmx\"")?;
    }
    let mut counts = super::collision::CollisionCounts::default();
    if surface_prop != "water" {
        let (overhead, ground): (Vec<_>, Vec<_>) = triangles
            .iter()
            .cloned()
            .partition(|triangle| triangle.overhead);
        let ground_patches = super::physics::patches(&ground);
        let overhead_patches = super::physics::patches(&overhead);
        let (collision, collision_counts) = collision_body(&ground_patches, &overhead_patches);
        counts = collision_counts;
        counts.check(&format!(
            "Model garryscape/{region_path}/{surface_prop}.mdl"
        ))?;
        fs::write(source.join("collision.dmx"), collision)?;
        writeln!(qc, "$collisionmodel \"collision.dmx\"\n{{\n    $concave\n    $weldposition -1\n    $maxconvexpieces {}\n}}",
            ground_patches.len().saturating_add(overhead_patches.len()))?;
    }
    fs::write(source.join("model.qc"), qc)?;
    for result in fs::read_dir(source)? {
        let entry = result?;
        if entry
            .file_name()
            .to_str()
            .and_then(|name| {
                name.strip_prefix("reference_")?
                    .strip_suffix(".dmx")?
                    .parse::<usize>()
                    .ok()
            })
            .is_some_and(|index| index >= body_count)
        {
            super::remove_generated_file(&entry.path())?;
        }
    }
    Ok(counts)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(
        clippy::min_ident_chars,
        reason = "retain coordinate and channel notation shared with the native reference algorithm"
    )]
    #[allow(
        clippy::absolute_paths,
        reason = "qualified names identify the format or IO operation directly"
    )]
    fn body_ids_are_unique_and_no_collision() {
        let v = Vertex {
            pos: [0.; 3],
            normal: [0., 0., 1.],
            uv: [0.; 2],
        };
        let t = Triangle {
            vertices: [v; 3],
            water: false,
            material: 0,
            underwater: false,
            overhead: false,
        };
        let a = body(core::slice::from_ref(&t), 0);
        let b = body(&[t], 1);
        assert!(a.contains("\"textureCoordinates\" \"vector2_array\"\n[\n\"0 0\""));
        assert!(a.contains("format model 1"));
        assert!(!b.contains("00000000-0000-0000-0000-"));
        assert!(!a.contains("collision"));
        assert!(!a.contains("50_50_water"));
    }
}
