// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source model-1/keyvalues2 DMX, one mesh per input. Several QC bodies still
//! compile into ONE MDL. This avoids `StudioMDL`'s fragile large-DMX mesh importer.
mod skeletal;

use crate::{
    region::{Triangle, Vertex},
    scenery::{CollisionComplexity, CollisionProfile, ProfileAxis},
};
use anyhow::{Context as _, Result};
use core::{
    array,
    borrow::Borrow,
    f32::consts::{FRAC_1_SQRT_2, PI, TAU},
    fmt::{self, Display, Write as _},
    hash::{Hash as _, Hasher as _},
    iter,
    num::NonZeroUsize,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    hash::DefaultHasher,
    path::Path,
};
/// Lowest allowed triangle count per DMX body.
pub(crate) const MIN_TRIANGLES: usize = 2400;
/// Highest allowed and default triangle count per DMX body.
pub(crate) const MAX_TRIANGLES: NonZeroUsize = NonZeroUsize::new(10316).unwrap();
/// Safe body size when every corner has different vertex attributes.
pub(super) const MAX_UNWELDED_TRIANGLES: usize = 7000;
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
    fn array(&mut self, name: &str, kind: &str, values: impl IntoIterator<Item = impl Display>) {
        writeln!(self.text, "\"{name}\" \"{kind}_array\"\n[").unwrap();
        let mut values = values.into_iter();
        let first = values.next();
        if let Some(first) = first {
            write!(self.text, "\"{first}\"").unwrap();
            for value in values {
                write!(self.text, ",\n\"{value}\"").unwrap();
            }
            self.text.push('\n');
        }
        self.text.push_str("]\n");
    }
}

/// Format a vector in-place in the DMX text buffer.
struct Components<const N: usize>([f32; N]);

impl<const N: usize> Display for Components<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((first, rest)) = self.0.split_first() {
            write!(f, "{first}")?;
            for value in rest {
                write!(f, " {value}")?;
            }
        }
        Ok(())
    }
}

/// A face index, or Source's end-of-polygon marker.
struct FaceIndex(Option<usize>);

impl Display for FaceIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(index) => index.fmt(f),
            None => f.write_str("-1"),
        }
    }
}

/// The attributes that must agree to share a DMX vertex.
#[rustc_unchecked_type_alias]
type VertexKey = (usize, [u32; 3], [u32; 3], [u32; 2]);

/// Make the same vertex key during partitioning and serialization.
fn vertex_key(material: usize, vertex: Vertex) -> VertexKey {
    (
        material,
        vertex.pos.map(f32::to_bits),
        vertex.normal.map(f32::to_bits),
        vertex.uv.map(f32::to_bits),
    )
}

/// Welded geometry, retaining the same vertex table used to enforce the `StudioMDL` limit.
#[derive(Default)]
pub(super) struct IndexedBody {
    /// Positions and their render attributes in first-use order.
    vertices: Vec<Vertex>,
    /// Indexed faces by material.
    faces: BTreeMap<usize, Vec<[usize; 3]>>,
}

impl IndexedBody {
    /// Add a face in source order and reuse identical corners.
    fn add(&mut self, triangle: &Triangle, indices: &mut HashMap<VertexKey, usize>) {
        let face = triangle.vertices.map(|vertex| {
            let key = vertex_key(triangle.material, vertex);
            *indices.entry(key).or_insert_with(|| {
                let index = self.vertices.len();
                self.vertices.push(vertex);
                index
            })
        });
        self.faces.entry(triangle.material).or_default().push(face);
    }

    /// Change axes after welding. The caller supplies a lossless transform.
    pub(super) fn transform(&mut self, change_axes: impl Fn(&mut Vertex)) {
        self.vertices.iter_mut().for_each(change_axes);
    }

    /// Serialize the welded body with explicit material names when supplied.
    pub(super) fn encode(&self, number: usize, names: &[String]) -> String {
        mesh_body(&self.vertices, &self.faces, number, names, None)
    }
}

/// Keep static render bodies within both `StudioMDL`'s triangle and vertex budgets.
pub(super) fn render_bodies<'mesh, Face>(
    mut remaining: &'mesh [Face],
    max_triangles: NonZeroUsize,
) -> impl Iterator<Item = IndexedBody> + use<'mesh, Face>
where
    Face: Borrow<Triangle> + 'mesh,
{
    const MAX_VERTICES: usize = MAX_UNWELDED_TRIANGLES * 3;
    let mut indices = HashMap::new();
    iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        indices.clear();
        let mut body = IndexedBody::default();
        let mut count = 0_usize;
        for input in remaining.iter().take(max_triangles.get()) {
            let face = input.borrow();
            if indices.len() > MAX_VERTICES.saturating_sub(3) {
                let [first, second, third] = face
                    .vertices
                    .map(|vertex| vertex_key(face.material, vertex));
                let additional = usize::from(!indices.contains_key(&first))
                    .saturating_add(usize::from(
                        first != second && !indices.contains_key(&second),
                    ))
                    .saturating_add(usize::from(
                        first != third && second != third && !indices.contains_key(&third),
                    ));
                if indices.len().saturating_add(additional) > MAX_VERTICES {
                    break;
                }
            }
            body.add(face, &mut indices);
            count = count.saturating_add(1);
        }
        remaining = remaining.split_at(count).1;
        Some(body)
    })
}

/// Serialize a body whose partitioning is already fixed by animation or collision.
pub(super) fn named_body(triangles: &[Triangle], number: usize, names: &[String]) -> String {
    let mut body = IndexedBody::default();
    let mut indices = HashMap::new();
    for face in triangles {
        body.add(face, &mut indices);
    }
    body.encode(number, names)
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
    motion: Option<&skeletal::Motion>,
) -> String {
    let mut d = Dmx {
        text: "<!-- dmx encoding keyvalues2 1 format model 1 -->\n".into(),
        body: number,
    };
    d.begin("DmElement", 1, "root");
    d.reference("skeleton", 2);
    d.reference("model", 2);
    if motion.is_some() {
        d.reference("animationList", skeletal::Motion::LIST);
    }
    d.end();
    d.begin("DmeModel", 2, "reference");
    d.reference("transform", 3);
    d.refs("children", &[1000, 5]);
    let joints: Vec<_> = motion
        .into_iter()
        .flat_map(skeletal::Motion::joint_ids)
        .collect();
    let transform_ids: Vec<_> = [1001, 6]
        .into_iter()
        .chain(joints.iter().map(|id| id.saturating_add(1)))
        .collect();
    d.refs("jointTransforms", &transform_ids);
    d.refs("baseStates", &[4]);
    d.end();
    d.transform(3, "model_transform");
    d.begin("DmeTransformList", 4, "bind");
    let bind_ids: Vec<_> = [1002, 8]
        .into_iter()
        .chain(joints.iter().map(|id| id.saturating_add(2)))
        .collect();
    d.refs("transforms", &bind_ids);
    d.end();
    d.begin("DmeJoint", 1000, "terrain_root");
    d.reference("transform", 1001);
    d.refs("children", &joints);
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
        ],
    );
    d.field("flipVCoordinates", "bool", "0");
    d.field("jointCount", "int", "1");
    d.array(
        "positions",
        "vector3",
        verts.iter().map(|vertex| Components(vertex.pos)),
    );
    d.array("positionsIndices", "int", 0..count);
    d.array(
        "normals",
        "vector3",
        verts.iter().map(|vertex| Components(vertex.normal)),
    );
    d.array("normalsIndices", "int", 0..count);
    d.array(
        "textureCoordinates",
        "vector2",
        verts.iter().map(|vertex| Components(vertex.uv)),
    );
    d.array("textureCoordinatesIndices", "int", 0..count);
    d.array("jointWeights", "float", iter::repeat_n("1", count));
    d.array(
        "jointIndices",
        "int",
        (0..count).map(|index| motion.map_or(0, |skin| skin.vertex_joint(index))),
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
            indices
                .iter()
                .flat_map(|&[a, b, c]| [Some(a), Some(b), Some(c), None].map(FaceIndex)),
        );
        d.end();
        d.begin("DmeMaterial", base.saturating_add(1), &name);
        d.field("mtlName", "string", &name);
        d.end();
    }
    if let Some(skin) = motion {
        skin.write(&mut d);
    }
    d.text
}
/// Indexed geometry for convex pieces whose boundaries must survive batching.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct CollisionMesh {
    /// Positions in the standalone collision file's coordinate system.
    pub vertices: Vec<[f32; 3]>,
    /// Indexed triangles. Each explicit hull has independent vertices.
    pub faces: Vec<[usize; 3]>,
    /// Number of independent convex hulls requested from `StudioMDL`.
    pub pieces: usize,
}

impl CollisionMesh {
    /// Encode the same hull boundaries as a standalone collision DMX.
    pub(super) fn write(&self, path: &Path) -> Result<()> {
        let vertices: Vec<_> = self
            .vertices
            .iter()
            .map(|&pos| Vertex {
                pos,
                normal: [0., 0., 1.],
                uv: [0.; 2],
            })
            .collect();
        fs::write(
            path,
            mesh_body(
                &vertices,
                &BTreeMap::from([(0, self.faces.clone())]),
                0,
                &[],
                None,
            ),
        )?;
        Ok(())
    }

    /// Count the indexed geometry against the `StudioMDL` limits.
    pub(super) const fn counts(&self) -> super::collision::CollisionCounts {
        super::collision::CollisionCounts {
            vertices: self.vertices.len(),
            triangles: self.faces.len(),
        }
    }
}

/// Keep all of a standalone convex proxy's points in one compiler hull.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::min_ident_chars,
    clippy::suboptimal_flops,
    reason = "use nondegenerate bridges between welded components"
)]
fn triangle_area_squared([[ax, ay, az], [bx, by, bz], [cx, cy, cz]]: [[f32; 3]; 3]) -> f32 {
    let [ux, uy, uz] = [bx - ax, by - ay, bz - az];
    let [vx, vy, vz] = [cx - ax, cy - ay, cz - az];
    [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx]
        .into_iter()
        .map(|value| value * value)
        .sum()
}

/// Position-weld geometry and bridge disconnected islands without adding points.
/// `StudioMDL` convexifies each component, so the new faces only determine connectivity.
#[allow(
    clippy::indexing_slicing,
    reason = "connectivity walks the mesh's own indices"
)]
fn batch_hull(triangles: &[Triangle]) -> Option<CollisionMesh> {
    let mut mesh = CollisionMesh {
        pieces: 1,
        ..CollisionMesh::default()
    };
    let mut ids = BTreeMap::new();
    for triangle in triangles {
        mesh.faces.push(triangle.vertices.map(|vertex| {
            let position = vertex
                .pos
                .map(|value| if value.abs() > 0. { value } else { 0. });
            *ids.entry(position.map(f32::to_bits)).or_insert_with(|| {
                let index = mesh.vertices.len();
                mesh.vertices.push(position);
                index
            })
        }));
    }
    if mesh.vertices.is_empty() {
        return None;
    }
    let mut neighbors = vec![Vec::new(); mesh.vertices.len()];
    for &[first, second, third] in &mesh.faces {
        neighbors[first].extend([second, third]);
        neighbors[second].push(first);
        neighbors[third].push(first);
    }
    let mut visited = vec![false; mesh.vertices.len()];
    let mut components = Vec::new();
    let mut first_component = Vec::new();
    for root in 0..mesh.vertices.len() {
        if visited[root] {
            continue;
        }
        components.push(root);
        let mut work = vec![root];
        while let Some(index) = work.pop() {
            if !visited[index] {
                visited[index] = true;
                if root == 0 {
                    first_component.push(index);
                }
                work.extend(neighbors[index].iter().copied());
            }
        }
    }
    if components.len() > 1 {
        let area = |face: [usize; 3]| triangle_area_squared(face.map(|index| mesh.vertices[index]));
        let first_indices: BTreeSet<_> = first_component.into_iter().collect();
        let [first, second, third] = mesh
            .faces
            .iter()
            .copied()
            .filter(|face| first_indices.contains(&face[0]))
            .filter(|face| area(*face) > 0.)
            .max_by(|left, right| area(*left).total_cmp(&area(*right)))?;
        for root in components.into_iter().skip(1) {
            if root == first || root == second || root == third {
                continue;
            }
            let candidates = [
                [first, second, root],
                [second, third, root],
                [third, first, root],
            ];
            let bridge = candidates
                .into_iter()
                .max_by(|left, right| area(*left).total_cmp(&area(*right)))?;
            if area(bridge) <= 0. {
                return None;
            }
            mesh.faces.push(bridge);
        }
    }
    Some(mesh)
}

/// Use a prism for wide or elongated flat ground rectangles. A single support
/// vertex under these faces can stall or crash `StudioMDL`.
#[allow(
    clippy::float_arithmetic,
    clippy::float_cmp,
    reason = "compare terrain spans and exact native heights"
)]
fn needs_ground_prism(polygon: &[[f32; 3]]) -> bool {
    const MAX_PYRAMID_ASPECT: f32 = 16.;
    const MAX_PYRAMID_SPAN: f32 = 2048.;
    let &[first, second, third, fourth] = polygon else {
        return false;
    };
    let [start_x, start_y, height] = first;
    let mut mins = [start_x, start_y];
    let mut maxs = mins;
    for [x, y, z] in [second, third, fourth] {
        if z != height {
            return false;
        }
        mins = [mins[0].min(x), mins[1].min(y)];
        maxs = [maxs[0].max(x), maxs[1].max(y)];
    }
    let [width, length] = [maxs[0] - mins[0], maxs[1] - mins[1]];
    let short_side = width.min(length);
    let long_side = width.max(length);
    short_side > 0. && (long_side > MAX_PYRAMID_SPAN || long_side > short_side * MAX_PYRAMID_ASPECT)
}

/// Bake ground and overhead patches into convex collision hulls.
#[allow(
    clippy::float_arithmetic,
    clippy::arithmetic_side_effects,
    reason = "construct convex hull support points in Source units"
)]
fn collision_body(ground: &[Vec<[f32; 3]>], overhead: &[Vec<[f32; 3]>]) -> CollisionMesh {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let vertex = |pos| Vertex {
        pos,
        normal: [0., 0., 1.],
        uv: [0., 0.],
    };
    for (polygon, flat_underside) in ground
        .iter()
        .map(|polygon| (polygon, needs_ground_prism(polygon)))
        .chain(overhead.iter().map(|polygon| (polygon, true)))
    {
        let start = vertices.len();
        vertices.extend(polygon.iter().copied().map(vertex));
        let bottom = vertices.len();
        if flat_underside {
            // Thinner flat hulls lost their lower corners in the compiled VPhysics mesh.
            const MIN_PRISM_THICKNESS: f32 = 0.5;
            let (lowest, highest) = polygon.iter().fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(low, high), &[_, _, height]| (low.min(height), high.max(height)),
            );
            let underside = lowest.min(highest - MIN_PRISM_THICKNESS);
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
        if flat_underside {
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
    CollisionMesh {
        vertices: vertices.into_iter().map(|point| point.pos).collect(),
        faces,
        pieces: ground.len().saturating_add(overhead.len()),
    }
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
fn panel_collision(triangles: &[Triangle], merge: bool) -> CollisionMesh {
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
    CollisionMesh {
        vertices: vertices.into_iter().map(|point| point.pos).collect(),
        faces,
        pieces,
    }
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
) -> Result<CollisionMesh> {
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
    Ok(CollisionMesh {
        vertices: vertices.into_iter().map(|point| point.pos).collect(),
        faces,
        pieces,
    })
}

/// Poses and repeat behavior of one native scenery sequence.
pub(super) struct AnimatedScenery<'frames> {
    /// Model geometry and duration for each pose.
    pub frames: &'frames [(u16, Vec<Triangle>)],
    /// Whether to replay the idle sequence.
    pub looping: bool,
    /// Material definitions for identifying opaque geometry.
    pub materials: &'frames [String],
    /// Avoid rigid fitting for assets whose native deformations are visible.
    pub exact_poses: bool,
}

/// Group opaque triangles by the material `StudioMDL` will actually draw.
fn opaque_pose_materials<'pose, 'material>(
    triangles: &'pose [Triangle],
    materials: &[Option<&'material str>],
) -> BTreeMap<&'material str, Vec<&'pose Triangle>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for face in triangles {
        if let Some(material) = materials.get(face.material).copied().flatten() {
            groups.entry(material).or_default().push(face);
        }
    }
    groups
}

/// Fixed and moving mesh bodies for an animation with shareable geometry.
struct PoseBodies {
    /// Materials whose full geometry remains identical throughout the sequence.
    fixed: Vec<Triangle>,
    /// Native poses with the fixed materials removed.
    moving: Vec<(u16, Vec<Triangle>)>,
}

/// Share complete material meshes that are unchanged in all native poses.
/// Keeping each material in one body avoids adding draw calls.
fn split_pose_bodies(frames: &[(u16, Vec<Triangle>)], materials: &[String]) -> Option<PoseBodies> {
    let opaque: Vec<_> = materials
        .iter()
        .map(|material| {
            (!material.contains("\"$translucent\"") && !material.contains("\"$additive\""))
                .then_some(material.as_str())
        })
        .collect();
    let mut shared = frames.first().map_or_else(BTreeMap::new, |frame| {
        opaque_pose_materials(&frame.1, &opaque)
    });
    for frame in frames.iter().skip(1) {
        if shared.is_empty() {
            break;
        }
        let groups = opaque_pose_materials(&frame.1, &opaque);
        shared.retain(|material, faces| groups.get(material) == Some(faces));
    }
    if shared.is_empty() {
        return None;
    }
    let is_shared = |face: &Triangle| {
        materials
            .get(face.material)
            .is_some_and(|material| shared.contains_key(material.as_str()))
    };
    let fixed = frames
        .first()
        .into_iter()
        .flat_map(|frame| &frame.1)
        .filter(|face| is_shared(face))
        .cloned()
        .collect();
    let poses = frames
        .iter()
        .map(|frame| {
            (
                frame.0,
                frame
                    .1
                    .iter()
                    .filter(|face| !is_shared(face))
                    .cloned()
                    .collect(),
            )
        })
        .collect();
    Some(PoseBodies {
        fixed,
        moving: poses,
    })
}

/// Write cached vertex poses as model bodies selected by compiled sequence events.
fn write_scenery_animation(
    source: &Path,
    qc: &mut String,
    motion: &AnimatedScenery<'_>,
    names: &[String],
    cap: NonZeroUsize,
) -> Result<()> {
    let frames = motion.frames;
    let looping = motion.looping;
    anyhow::ensure!(
        frames.iter().all(|frame| frame.1.len() <= cap.get()),
        "Animated scenery exceeds the triangle limit of {cap}"
    );
    let animation_file = source.join("animation.dmx");
    if let Some(document) = (!motion.exact_poses)
        .then(|| skeletal::encode(frames, names, looping))
        .flatten()
    {
        fs::write(&animation_file, document)?;
        for entry in fs::read_dir(source)? {
            let file = entry?;
            let path = file.path();
            if path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| stem.starts_with("pose_"))
                && path.extension().is_some_and(|extension| extension == "dmx")
            {
                super::remove_generated_file(&file.path())?;
            }
        }
        let repeat = if looping { "loop " } else { "" };
        writeln!(
            qc,
            "$body model \"animation.dmx\"\n$sequence idle \"animation.dmx\" {{ blockname idle rotate -90 fps 50 {repeat}ACT_IDLE 1 }}"
        )?;
        return Ok(());
    }
    super::remove_generated_file(&animation_file)?;
    let split = split_pose_bodies(frames, motion.materials);
    let poses = if let Some(bodies) = split.as_ref() {
        let file = "reference_static.dmx";
        fs::write(source.join(file), named_body(&bodies.fixed, 0, names))?;
        writeln!(qc, "$body reference \"{file}\"")?;
        if bodies.moving.iter().all(|frame| frame.1.is_empty()) {
            writeln!(
                qc,
                "$sequence idle \"{file}\" {{ rotate -90 fps 50 ACT_IDLE 1 }}"
            )?;
            return Ok(());
        }
        bodies.moving.as_slice()
    } else {
        frames
    };
    qc.push_str("$bodygroup pose\n{\n");
    let mut events = String::new();
    let mut tick = 0_usize;
    let mut bodies = BTreeMap::<u64, Vec<(usize, &[Triangle])>>::new();
    let mut next_body = 0_usize;
    let mut sequence_body = None;
    for frame in poses {
        let (delay, triangles) = (frame.0, &frame.1);
        let mut hash = DefaultHasher::new();
        for triangle in triangles {
            triangle.material.hash(&mut hash);
            for vertex in triangle.vertices {
                for component in vertex.pos.into_iter().chain(vertex.normal).chain(vertex.uv) {
                    component.to_bits().hash(&mut hash);
                }
            }
        }
        let entries = bodies.entry(hash.finish()).or_default();
        let existing = entries.iter().find(|entry| entry.1 == triangles.as_slice());
        let index = if let Some(&(index, _)) = existing {
            index
        } else {
            let index = next_body;
            next_body = next_body.saturating_add(1);
            entries.push((index, triangles));
            if triangles.is_empty() {
                qc.push_str("blank\n");
            } else {
                let name = format!("pose_{index}.dmx");
                fs::write(source.join(&name), named_body(triangles, 0, names))?;
                writeln!(qc, "studio \"{name}\"")?;
                let _: &mut String = sequence_body.get_or_insert(name);
            }
            index
        };
        writeln!(
            events,
            "{{ event AE_CL_BODYGROUP_SET_VALUE {tick} \"pose {index}\" }}"
        )?;
        tick = tick.saturating_add(usize::from(delay));
    }
    qc.push_str("}\n");
    let sequence = sequence_body.ok_or_else(|| anyhow::anyhow!("No visible scenery poses"))?;
    super::remove_generated_file(&source.join("sequence.smd"))?;
    let repeat = if looping { "loop " } else { "" };
    let frame_count = tick.saturating_add(1);
    writeln!(
        qc,
        "$sequence idle \"{sequence}\" {{\nrotate -90 fps 50 numframes {frame_count} {repeat}ACT_IDLE 1\n{events}}}"
    )?;
    Ok(())
}

/// A convex piece between two four-corner profiles.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Prism(pub [[[f32; 3]; 4]; 2]);

/// Serialize explicit convex pieces with independent, closed surfaces.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "triangle offsets are bounded by the collision budget"
)]
fn scenery_prisms(prisms: &[Prism]) -> CollisionMesh {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for prism in prisms {
        let start = vertices.len();
        vertices.extend(prism.0.iter().flatten().map(|&pos| Vertex {
            pos,
            normal: [0., 0., 1.],
            uv: [0.; 2],
        }));
        for face in [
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
        ] {
            faces.push(face.map(|index| start + index));
        }
    }
    CollisionMesh {
        vertices: vertices.into_iter().map(|point| point.pos).collect(),
        faces,
        pieces: prisms.len(),
    }
}

/// Follow the ordered tread levels with convex ramps around a circular opening.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::suboptimal_flops,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::min_ident_chars,
    reason = "fit a bounded polygonal spiral using model-space points"
)]
fn spiral_prisms(triangles: &[Triangle], limit: usize) -> Result<Vec<Prism>> {
    let mut levels = BTreeMap::<i32, Vec<[f32; 3]>>::new();
    for face in triangles {
        let points = face.vertices.map(|vertex| vertex.pos);
        let height = points[0][2];
        if face.vertices[0].normal[2] > 0.99
            && points.iter().all(|point| (point[2] - height).abs() < 0.001)
        {
            levels
                .entry((height * 1000.) as i32)
                .or_default()
                .extend(points);
        }
    }
    let treads: Vec<_> = levels
        .into_values()
        .filter(|points| {
            let [[min_x, max_x], [min_y, max_y], _] = profile_bounds(points.iter().copied());
            (max_x - min_x) * (max_y - min_y) > 24.
        })
        .collect();
    anyhow::ensure!(
        treads.len() >= 3 && limit > 0,
        "Spiral ramp requires at least three tread levels"
    );
    let mut curve = Vec::<(f32, f32)>::new();
    let mut outer = 0_f32;
    let mut inner = f32::INFINITY;
    for (index, tread) in treads.iter().enumerate() {
        let [sum_x, sum_y] = tread
            .iter()
            .fold([0., 0.], |[x, y], point| [x + point[0], y + point[1]]);
        let angle = sum_y.atan2(sum_x);
        let unwrapped = curve.last().map_or(angle, |point| {
            point.0 + (angle - point.0 + PI).rem_euclid(TAU) - PI
        });
        curve.push((unwrapped, tread[0][2]));
        // Terminal landings may extend beyond the circular tread footprint.
        if index != 0 && index + 1 < treads.len() {
            for &[x, y, _] in tread {
                let radius = x.hypot(y);
                outer = outer.max(radius);
                if radius > 1. {
                    inner = inner.min(radius);
                }
            }
        }
    }
    anyhow::ensure!(
        outer.is_finite() && outer > 2.,
        "Spiral ramp has no radial extent"
    );
    inner = inner.max(outer * 0.23).min(outer * 0.65);
    let sections = limit.min(curve.len() - 1);
    let mut pieces = Vec::with_capacity(sections);
    for index in 0..sections {
        let point_at = |step: usize| {
            (step * (curve.len() - 1_usize))
                .checked_div(sections)
                .unwrap_or_default()
        };
        let (start, rise_start) = curve[point_at(index)];
        let (end, rise_end) = curve[point_at(index + 1)];
        if (end - start).abs() < 0.01 {
            continue;
        }
        let half_angle = (end - start) * 0.5;
        let direction = start.midpoint(end);
        let (tangent_x, tangent_y) = (-direction.sin(), direction.cos());
        let traversal = 2. * half_angle.sin() * inner.midpoint(outer);
        let grade = ((rise_end - rise_start) / traversal).clamp(-1., 1.);
        let height = rise_start.midpoint(rise_end);
        let radius = inner / half_angle.cos().max(0.5);
        let mut ring = [(start, radius), (start, outer), (end, outer), (end, radius)];
        if end < start {
            ring.reverse();
        }
        let top = ring.map(|(angle, distance)| {
            let [x, y] = [angle.cos() * distance, angle.sin() * distance];
            [x, y, height + grade * (x * tangent_x + y * tangent_y)]
        });
        let bottom = top.map(|[x, y, z]| [x, y, z - 2.]);
        pieces.push(Prism([bottom, top]));
    }
    Ok(pieces)
}

/// Write scenery render geometry and its optional single-model preview collision.
#[allow(
    clippy::too_many_arguments,
    reason = "export parameters and bounds apply to one static model"
)]
pub(super) fn write_scenery(
    triangles: &[Triangle],
    names: &[String],
    source: &Path,
    path: &str,
    stem: &str,
    surface: &str,
    collision: Option<&SceneryCollision>,
    animation: Option<AnimatedScenery<'_>>,
    max_triangles: NonZeroUsize,
) -> Result<()> {
    let mut qc = format!(
        "$modelname \"garryscape/{path}/{stem}.mdl\"\n$cdmaterials \"models/garryscape/{path}/\"\n$surfaceprop {surface}\n"
    );
    if let Some(motion) = animation {
        write_scenery_animation(source, &mut qc, &motion, names, max_triangles)?;
    } else {
        qc.push_str("$staticprop\n");
        for (index, chunk) in render_bodies(triangles, max_triangles).enumerate() {
            fs::write(
                source.join(format!("reference_{index}.dmx")),
                chunk.encode(index, names),
            )?;
            writeln!(qc, "$body scenery_{index} \"reference_{index}.dmx\"")?;
        }
        qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
    }
    if let Some(recipe) = collision {
        let model = format!("garryscape/{path}/{stem}.mdl");
        let (proxy, concave_limit) = recipe.solve(&model)?;
        let file = source.join("collision.dmx");
        if let Some(mesh) = proxy {
            mesh.counts().check(&model)?;
            mesh.write(&file)?;
        } else {
            super::collision::CollisionCounts {
                vertices: recipe.triangles.len().saturating_mul(3),
                triangles: recipe.triangles.len(),
            }
            .check(&model)?;
            fs::write(file, named_body(&recipe.triangles, 0, &[]))?;
        }
        if let Some(limit) = concave_limit {
            writeln!(qc, "$collisionmodel \"collision.dmx\" {{ $concave $weldposition -1 $maxconvexpieces {limit} }}")?;
        } else {
            qc.push_str("$collisionmodel \"collision.dmx\" { }\n");
        }
    }
    fs::write(source.join("model.qc"), qc)?;
    Ok(())
}

/// Unsolved local collision inputs, shared by all placements of a scenery variant.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SceneryCollision {
    /// Geometry before visual-only seam patches.
    pub triangles: Vec<Triangle>,
    /// Shape to fit to the geometry.
    pub complexity: CollisionComplexity,
    /// Configured hull limit for this shape.
    pub max_pieces: Option<usize>,
    /// Profile settings and reflection flag.
    pub profile: Option<(CollisionProfile, bool)>,
    /// Explicit hulls authored for this model.
    pub prisms: Vec<Prism>,
}

impl SceneryCollision {
    /// Make a batch hull with independent indices even for a single convex piece.
    pub(super) fn batch_mesh(&self, model: &str) -> Result<CollisionMesh> {
        if let Some(mesh) = self.solve(model)?.0 {
            return Ok(mesh);
        }
        batch_hull(&self.triangles)
            .ok_or_else(|| anyhow::anyhow!("Cannot build a collision hull for {model}"))
    }

    /// Fit the configured proxy. A missing mesh requests a single native convex hull.
    #[allow(
        clippy::float_arithmetic,
        clippy::suboptimal_flops,
        reason = "fit collision proxies to model vertices"
    )]
    fn solve(&self, model: &str) -> Result<(Option<CollisionMesh>, Option<usize>)> {
        let collision_triangles = &self.triangles;
        let complexity = self.complexity;
        let shell = complexity == CollisionComplexity::Shell;
        let panels = complexity == CollisionComplexity::Panels || shell;
        let limit = self.max_pieces.unwrap_or(if panels { 320 } else { 64 });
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
            "Model {model} needs {} collision pieces, over its budget of {limit}",
            treads.len()
        );
        let stepped_collision = !treads.is_empty();
        let profiled = complexity == CollisionComplexity::Profile;
        let spiral = if complexity == CollisionComplexity::Spiral {
            spiral_prisms(collision_triangles, limit)?
        } else {
            Vec::new()
        };
        let custom = if spiral.is_empty() {
            self.prisms.as_slice()
        } else {
            spiral.as_slice()
        };
        let collision = if !custom.is_empty() {
            anyhow::ensure!(
                custom.len() <= limit,
                "Model {model} exceeds its hull budget"
            );
            Some(scenery_prisms(custom))
        } else if profiled {
            let (settings, mirrored) = self
                .profile
                .ok_or_else(|| anyhow::anyhow!("Missing collision profile for {model}"))?;
            let mesh = profile_collision(collision_triangles, settings, mirrored, limit)?;
            anyhow::ensure!(mesh.pieces != 0, "Empty collision profile for {model}");
            Some(mesh)
        } else if panels {
            let mesh = panel_collision(collision_triangles, shell);
            let pieces = mesh.pieces;
            anyhow::ensure!(
                pieces <= limit,
                "Model {model} needs {pieces} collision pieces, over its budget of {limit}"
            );
            Some(mesh)
        } else if stepped_collision {
            Some(collision_body(&[], &treads))
        } else if (complexity == CollisionComplexity::Auto && use_scenery_hull(collision_triangles))
            || complexity == CollisionComplexity::Hull
        {
            None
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
            Some(collision_box(mins, maxs))
        };
        Ok((
            collision,
            (panels || stepped_collision || profiled || !custom.is_empty()).then_some(limit),
        ))
    }
}

/// Create an indexed box with its own independent hull.
pub(super) fn collision_box(mins: [f32; 3], maxs: [f32; 3]) -> CollisionMesh {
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
    ];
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
    CollisionMesh {
        vertices: vertices.to_vec(),
        faces,
        pieces: 1,
    }
}

/// Write DMX mesh bodies and the QC that compiles them into one model.
#[allow(
    clippy::float_arithmetic,
    reason = "reverse normals for visible ceiling undersides"
)]
pub(super) fn write(
    triangles: &[&Triangle],
    source: &Path,
    region_path: &str,
    surface_prop: &str,
    max_triangles: NonZeroUsize,
    solid: bool,
) -> Result<super::collision::CollisionCounts> {
    let mut qc=format!("$modelname \"garryscape/{region_path}/{surface_prop}.mdl\"\n$cdmaterials \"models/garryscape/{region_path}/\"\n$staticprop\n");
    let liquid = super::collision::is_liquid(surface_prop);
    if solid {
        writeln!(qc, "$surfaceprop {surface_prop}")?;
    }
    if liquid {
        qc.push_str("$mostlyopaque\n");
    }
    let mut underside = Vec::new();
    underside.extend(
        triangles
            .iter()
            .filter(|triangle| triangle.overhead)
            .map(|triangle| (*triangle).clone())
            .map(|mut triangle| {
                triangle.vertices.swap(1, 2);
                for vertex in &mut triangle.vertices {
                    vertex.normal = vertex.normal.map(|axis| -axis);
                }
                triangle
            }),
    );
    let mut body_count = 0;
    for (i, chunk) in render_bodies(triangles, max_triangles).enumerate() {
        fs::write(
            source.join(format!("reference_{i}.dmx")),
            chunk.encode(i, &[]),
        )?;
        writeln!(qc, "$body terrain_{i} \"reference_{i}.dmx\"")?;
        body_count = i.saturating_add(1);
    }
    qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
    for (index, chunk) in render_bodies(&underside, max_triangles).enumerate() {
        let body_index = body_count.saturating_add(index);
        fs::write(
            source.join(format!("underside_{index}.dmx")),
            chunk.encode(body_index, &[]),
        )?;
        writeln!(qc, "$body underside_{index} \"underside_{index}.dmx\"")?;
    }
    let mut counts = super::collision::CollisionCounts::default();
    if solid {
        let (overhead, ground): (Vec<_>, Vec<_>) = triangles
            .iter()
            .filter(|triangle| !triangle.water)
            .copied()
            .partition(|triangle| triangle.overhead);
        let ground_patches = super::physics::ground_patches(&ground);
        let overhead_patches = super::physics::patches(&overhead);
        let collision = collision_body(&ground_patches, &overhead_patches);
        counts = collision.counts();
        collision.write(&source.join("collision.dmx"))?;
        writeln!(qc, "$collisionmodel \"collision.dmx\"\n{{\n    $concave\n    $weldposition -1\n    $maxconvexpieces {}\n}}",
             ground_patches.len().saturating_add(overhead_patches.len()))?;
    } else {
        super::remove_generated_file(&source.join("collision.dmx"))?;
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
    use core::slice::from_ref;

    #[test]
    #[allow(
        clippy::float_cmp,
        reason = "the fixture uses exactly representable coordinates"
    )]
    fn long_flat_ground_keeps_its_top_as_one_prism() {
        let rectangle = |width, depth| {
            vec![
                [0., 0., 0.],
                [width, 0., 0.],
                [width, depth, 0.],
                [0., depth, 0.],
            ]
        };
        for patch in [rectangle(124., 4.), rectangle(2742., 653.)] {
            let prism = collision_body(from_ref(&patch), &[]);
            assert_eq!(prism.pieces, 1);
            assert_eq!(prism.vertices.len(), 8);
            assert!(prism.vertices.iter().take(4).eq(&patch));
            assert!(prism
                .vertices
                .iter()
                .skip(4)
                .all(|&[_, _, height]| height == -0.5));
        }
        assert_eq!(collision_body(&[rectangle(16., 4.)], &[]).vertices.len(), 5);
    }

    #[test]
    #[allow(
        clippy::min_ident_chars,
        reason = "retain coordinate and channel notation shared with the native reference algorithm"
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
        let a = named_body(from_ref(&t), 0, &[]);
        let b = named_body(&[t], 1, &[]);
        assert!(a.contains("\"textureCoordinates\" \"vector2_array\"\n[\n\"0 0\""));
        assert!(a.contains("format model 1"));
        assert!(!b.contains("00000000-0000-0000-0000-"));
        assert!(!a.contains("collision"));
        assert!(!a.contains("50_50_water"));
    }
}
