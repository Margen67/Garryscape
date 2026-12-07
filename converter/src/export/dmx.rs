// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source model-1/keyvalues2 DMX, one mesh per input. Several QC bodies still
//! compile into ONE MDL. This avoids `StudioMDL`'s fragile large-DMX mesh importer.
use crate::{
    region::{Triangle, Vertex},
    scenery::CollisionComplexity,
};
use anyhow::Result;
use core::{fmt::Write as _, num::NonZeroUsize};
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
        core::iter::repeat_with(|| "1".into()).take(count),
    );
    d.array(
        "jointIndices",
        "int",
        core::iter::repeat_with(|| "0".into()).take(count),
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

/// Build independent solid slabs so a wood frame does not fill its glass opening.
#[allow(
    clippy::float_arithmetic,
    clippy::default_numeric_fallback,
    clippy::arithmetic_side_effects,
    reason = "extrude each face inward by a small amount"
)]
fn panel_collision(triangles: &[Triangle]) -> (String, super::collision::CollisionCounts) {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for triangle in triangles {
        let base = vertices.len();
        let normal = triangle
            .vertices
            .first()
            .map_or([0.; 3], |vertex| vertex.normal);
        vertices.extend(triangle.vertices);
        vertices.extend(triangle.vertices.map(|vertex| {
            let mut bottom = vertex;
            for (coord, axis) in bottom.pos.iter_mut().zip(normal) {
                *coord -= axis;
            }
            bottom
        }));
        faces.extend(
            [
                [0, 1, 2],
                [3, 5, 4],
                [0, 3, 1],
                [1, 3, 4],
                [1, 4, 2],
                [2, 4, 5],
                [2, 5, 0],
                [0, 5, 3],
            ]
            .map(|face| face.map(|corner| base.saturating_add(corner))),
        );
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

/// Write static scenery assets and a single convex blocking proxy when applicable.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::float_arithmetic,
    reason = "export parameters and bounds apply to one static model"
)]
pub(super) fn write_scenery(
    triangles: &[Triangle],
    names: &[String],
    source: &Path,
    path: &str,
    stem: &str,
    surface: &str,
    solid: bool,
    complexity: CollisionComplexity,
    max_pieces: Option<usize>,
    max_triangles: NonZeroUsize,
) -> Result<()> {
    let mut qc = format!(
        "$modelname \"garryscape/{path}/{stem}.mdl\"\n$cdmaterials \"models/garryscape/{path}/\"\n$staticprop\n$surfaceprop {surface}\n"
    );
    for (index, chunk) in triangles.chunks(max_triangles.get()).enumerate() {
        fs::write(
            source.join(format!("reference_{index}.dmx")),
            named_body(chunk, index, names, true),
        )?;
        writeln!(qc, "$body scenery_{index} \"reference_{index}.dmx\"")?;
    }
    qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
    if solid {
        let panels = complexity == CollisionComplexity::Panels;
        let limit = max_pieces.unwrap_or(if panels { 320 } else { 64 });
        let treads = if complexity == CollisionComplexity::Treads {
            let walkable: Vec<_> = triangles
                .iter()
                .filter(|face| face.vertices[0].normal[2] > 0.9)
                .cloned()
                .collect();
            super::physics::patches(&walkable)
        } else {
            Vec::new()
        };
        anyhow::ensure!(
            treads.len() <= limit,
            "Model {path}/{stem} needs {} collision pieces, over its budget of {limit}",
            treads.len()
        );
        let stepped_collision = !treads.is_empty();
        if panels {
            anyhow::ensure!(
                triangles.len() <= limit,
                "Model {path}/{stem} needs {} collision pieces, over its budget of {limit}",
                triangles.len()
            );
            let (body, counts) = panel_collision(triangles);
            counts.check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(source.join("collision.dmx"), body)?;
        } else if stepped_collision {
            let (body, counts) = collision_body(&[], &treads);
            counts.check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(source.join("collision.dmx"), body)?;
        } else if complexity == CollisionComplexity::Auto && use_scenery_hull(triangles) {
            // StudioMDL builds one convex hull around the model's own points.
            let vertices = triangles.len().saturating_mul(3);
            super::collision::CollisionCounts {
                vertices,
                triangles: triangles.len(),
            }
            .check(&format!("Model garryscape/{path}/{stem}.mdl"))?;
            fs::write(
                source.join("collision.dmx"),
                named_body(triangles, 0, &[], true),
            )?;
        } else {
            let mut mins = [f32::INFINITY; 3];
            let mut maxs = [f32::NEG_INFINITY; 3];
            for point in triangles.iter().flat_map(|triangle| triangle.vertices) {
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
        if panels || stepped_collision {
            writeln!(
                qc,
                "$collisionmodel \"collision.dmx\" {{ $concave $maxconvexpieces {limit} }}"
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
