// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source model-1/keyvalues2 DMX, one mesh per input. Several QC bodies still
//! compile into ONE MDL. This avoids `StudioMDL`'s fragile large-DMX mesh importer.
use crate::region::{Triangle, Vertex};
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
    let mut faces = BTreeMap::<usize, Vec<_>>::new();
    let mut vertices = Vec::new();
    for triangle in triangles {
        let first = vertices.len();
        faces.entry(triangle.material).or_default().push([
            first,
            first.saturating_add(1),
            first.saturating_add(2),
        ]);
        vertices.extend(triangle.vertices);
    }
    mesh_body(&vertices, &faces, number)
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
fn mesh_body(verts: &[Vertex], faces: &BTreeMap<usize, Vec<[usize; 3]>>, number: usize) -> String {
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
        let name = material.to_string();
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
/// Give each patch a single underside vertex so the baked hull needs fewer faces.
#[allow(
    clippy::float_arithmetic,
    clippy::arithmetic_side_effects,
    reason = "calculate the support point of a bounded polygon in Source units"
)]
fn collision_body(patches: &[Vec<[f32; 3]>]) -> String {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for polygon in patches {
        let start = vertices.len();
        let mut center = [0.; 3];
        let mut corners = 0_f32;
        for &pos in polygon {
            vertices.push(Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0., 0.],
            });
            for (sum, coord) in center.iter_mut().zip(pos) {
                *sum += coord;
            }
            corners += 1.;
        }
        let bottom = vertices.len();
        let [x, y, z] = center.map(|sum| sum / corners);
        vertices.push(Vertex {
            pos: [x, y, z - 4.],
            normal: [0., 0., 1.],
            uv: [0., 0.],
        });
        // One connecting side is enough for StudioMDL to group the point cloud.
        faces.push([start, bottom, start.saturating_add(1)]);
        for corner in 1..polygon.len().saturating_sub(1) {
            faces.push([
                start,
                start.saturating_add(corner),
                start.saturating_add(corner).saturating_add(1),
            ]);
        }
    }
    mesh_body(&vertices, &BTreeMap::from([(0, faces)]), 0)
}

/// Write DMX mesh bodies and the QC that compiles them into one model.
pub(crate) fn write(
    triangles: &[Triangle],
    source: &Path,
    region_path: &str,
    surface_prop: &str,
    max_triangles: NonZeroUsize,
) -> Result<()> {
    let mut qc=format!("$modelname \"garryscape/{region_path}/{surface_prop}.mdl\"\n$cdmaterials \"models/garryscape/{region_path}/\"\n$staticprop\n$surfaceprop {surface_prop}\n");
    let bodies = triangles.chunks(max_triangles.get());
    let body_count = bodies.len();
    for (i, chunk) in bodies.enumerate() {
        fs::write(source.join(format!("reference_{i}.dmx")), body(chunk, i))?;
        writeln!(qc, "$body terrain_{i} \"reference_{i}.dmx\"")?;
    }
    qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
    if surface_prop != "water" {
        let patches = super::physics::patches(triangles);
        fs::write(source.join("collision.dmx"), collision_body(&patches))?;
        writeln!(qc, "$collisionmodel \"collision.dmx\"\n{{\n    $concave\n    $weldposition -1\n    $maxconvexpieces {}\n}}",
            patches.len())?;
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
    Ok(())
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
