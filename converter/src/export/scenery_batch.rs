// SPDX-License-Identifier: AGPL-3.0-or-later
//! Batch static scenery within a region while preserving explicit hull boundaries.
use super::dmx::{self, CollisionMesh, SceneryCollision};
use crate::{
    region::{Triangle, Vertex},
    scenery::Placement,
};
use anyhow::{Context as _, Result};
use core::{cell::OnceCell, cmp::Ordering, fmt::Write as _, iter::once, num::NonZeroUsize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    rc::Rc,
};

/// Static geometry and materials for one region.
#[derive(Default)]
pub(super) struct Batch {
    /// Transformed triangles.
    faces: Vec<Triangle>,
    /// Unique material definitions in binding order.
    materials: Vec<String>,
    /// Map material definitions to their binding indices.
    material_ids: BTreeMap<String, usize>,
    /// Jobs to solve once all placements are grouped.
    colliders: Vec<(Rc<Collider>, PlacementTransform)>,
    /// Shared textures required by this solid batch.
    textures: BTreeSet<String>,
}

/// One reusable, unsolved model shape for a set of scenery placements.
pub(super) struct Collider {
    /// Asset name for collision diagnostics.
    model: String,
    /// Animated DMX vertices are already in compiled Source axes.
    animated: bool,
    /// The unsolved local model geometry and collision settings.
    recipe: SceneryCollision,
    /// Fit each variant at most once, even when used in several batches.
    mesh: OnceCell<CollisionMesh>,
}

impl Collider {
    /// Record the raw collision inputs without fitting a hull.
    pub(super) const fn new(model: String, animated: bool, recipe: SceneryCollision) -> Self {
        Self {
            model,
            animated,
            recipe,
            mesh: OnceCell::new(),
        }
    }
}

/// Translation and cached trigonometric terms of one scenery placement.
#[derive(Clone, Copy)]
struct PlacementTransform {
    /// Translation in compiled Source coordinates.
    origin: [f32; 3],
    /// Pitch sine and cosine.
    pitch: (f32, f32),
    /// Roll sine and cosine.
    roll: (f32, f32),
    /// Yaw sine and cosine.
    yaw: (f32, f32),
}

impl PlacementTransform {
    /// Calculate the transform once for both the render and collision geometry.
    #[allow(
        clippy::float_arithmetic,
        clippy::suboptimal_flops,
        clippy::shadow_reuse,
        clippy::min_ident_chars,
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "explicit Source Euler rotation"
    )]
    fn new(place: &Placement) -> Self {
        let yaw = match place.yaw.rem_euclid(360) {
            0_i32 => (0., 1.),
            90_i32 => (1., 0.),
            180_i32 => (0., -1.),
            270_i32 => (-1., 0.),
            _ => (place.yaw as f32).to_radians().sin_cos(),
        };
        Self {
            origin: place.position,
            pitch: place.slope[0].to_radians().sin_cos(),
            roll: place.slope[1].to_radians().sin_cos(),
            yaw,
        }
    }

    /// Apply Source pitch, yaw and roll to a model-space direction.
    #[allow(
        clippy::float_arithmetic,
        clippy::suboptimal_flops,
        clippy::shadow_reuse,
        clippy::min_ident_chars,
        reason = "preserve the native Euler operation order"
    )]
    fn rotate(self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let (pitch_s, pitch_c) = self.pitch;
        let (roll_s, roll_c) = self.roll;
        let (yaw_s, yaw_c) = self.yaw;
        let (y, z) = (roll_c * y - roll_s * z, roll_s * y + roll_c * z);
        let (x, z) = (pitch_c * x + pitch_s * z, -pitch_s * x + pitch_c * z);
        [yaw_c * x - yaw_s * y, yaw_s * x + yaw_c * y, z]
    }

    /// Match the transformed render mesh, using the compiled model's Source yaw.
    #[allow(
        clippy::float_arithmetic,
        reason = "translate local scenery into the region"
    )]
    fn position(self, [east, north, height]: [f32; 3]) -> [f32; 3] {
        let mut position = self.rotate([-north, east, height]);
        for (value, offset) in position.iter_mut().zip(self.origin) {
            *value += offset;
        }
        position
    }
}

/// Maximum materials accepted by Garry's Mod's `StudioMDL`.
pub(super) const MATERIAL_LIMIT: usize = 64;

/// Conservative `StudioMDL` body count budget for a render batch.
const BATCH_BODIES: usize = 20;

/// Axis-aligned hull whose bounds can be combined without adding solid space.
struct BoxBounds {
    /// Minimum and maximum for each axis.
    axes: [[f32; 2]; 3],
}

impl BoxBounds {
    /// Identify a full rectangular hull by its eight distinct corners.
    #[allow(
        clippy::float_cmp,
        reason = "only merge boxes with exactly matching bounds"
    )]
    fn from_corners(vertices: &[[f32; 3]]) -> Option<Self> {
        if vertices.len() != 8 {
            return None;
        }
        let mut axes = [[f32::INFINITY, f32::NEG_INFINITY]; 3];
        for vertex in vertices {
            for (range, &value) in axes.iter_mut().zip(vertex) {
                let [lo, hi] = *range;
                *range = [lo.min(value), hi.max(value)];
            }
        }
        let mut corners = BTreeSet::new();
        for vertex in vertices {
            let mut corner = [false; 3];
            for ((flag, [lo, hi]), &value) in corner.iter_mut().zip(axes).zip(vertex) {
                if lo == hi || (value != lo && value != hi) {
                    return None;
                }
                *flag = value == hi;
            }
            let _fresh = corners.insert(corner);
        }
        (corners.len() == 8).then_some(Self { axes })
    }
}

/// Merge touching or overlapping boxes that have the same bounds on two axes.
#[allow(
    clippy::indexing_slicing,
    clippy::float_cmp,
    reason = "compare exact rectangular cross sections along the three known axes"
)]
fn merge_boxes(mut boxes: Vec<BoxBounds>) -> Vec<BoxBounds> {
    for [direction, first, second] in [[0, 1, 2], [1, 0, 2], [2, 0, 1]] {
        let key = |bounds: &BoxBounds| [first, second, direction].map(|axis| bounds.axes[axis]);
        boxes.sort_unstable_by(|left, right| {
            key(left)
                .into_iter()
                .flatten()
                .zip(key(right).into_iter().flatten())
                .map(|(lhs, rhs)| lhs.total_cmp(&rhs))
                .find(|order| order.is_ne())
                .unwrap_or(Ordering::Equal)
        });
        let mut merged: Vec<BoxBounds> = Vec::new();
        for bounds in boxes {
            if let Some(previous) = merged.last_mut().filter(|other| {
                other.axes[first] == bounds.axes[first]
                    && other.axes[second] == bounds.axes[second]
                    && bounds.axes[direction][0] <= other.axes[direction][1]
            }) {
                previous.axes[direction][1] =
                    previous.axes[direction][1].max(bounds.axes[direction][1]);
            } else {
                merged.push(bounds);
            }
        }
        boxes = merged;
    }
    boxes
}

/// Add independently indexed convex pieces to the same DMX.
fn append_collision(
    target: &mut CollisionMesh,
    vertices: Vec<[f32; 3]>,
    faces: &[[usize; 3]],
    pieces: usize,
) {
    let start = target.vertices.len();
    target.vertices.extend(vertices);
    target.faces.extend(
        faces
            .iter()
            .map(|face| face.map(|index| start.saturating_add(index))),
    );
    target.pieces = target.pieces.saturating_add(pieces);
}

impl Batch {
    /// Textures referenced by the assembled render geometry.
    pub(super) const fn textures(&self) -> &BTreeSet<String> {
        &self.textures
    }

    /// Append geometry for each placement in region coordinates.
    #[allow(
        clippy::float_arithmetic,
        clippy::indexing_slicing,
        clippy::min_ident_chars,
        clippy::as_conversions,
        clippy::cast_precision_loss,
        clippy::shadow_reuse,
        clippy::shadow_unrelated,
        reason = "transform the compiled scenery axes and use validated material indices"
    )]
    pub(super) fn add(
        &mut self,
        triangles: &[Triangle],
        places: &[Placement],
        materials: &[String],
    ) {
        self.append_geometry(
            triangles,
            places.iter().map(PlacementTransform::new),
            materials,
        );
    }

    /// Append geometry using the cached placement transforms.
    #[allow(
        clippy::float_arithmetic,
        clippy::indexing_slicing,
        clippy::min_ident_chars,
        reason = "convert compiled scenery axes with validated material indices"
    )]
    fn append_geometry(
        &mut self,
        triangles: &[Triangle],
        places: impl Iterator<Item = PlacementTransform>,
        materials: &[String],
    ) {
        let ids: Vec<_> = materials
            .iter()
            .map(|material| {
                *self
                    .material_ids
                    .entry(material.clone())
                    .or_insert_with(|| {
                        let index = self.materials.len();
                        self.materials.push(material.clone());
                        index
                    })
            })
            .collect();
        for place in places {
            self.faces.extend(triangles.iter().map(|face| {
                let mut built = face.clone();
                built.material = ids[face.material];
                for vertex in &mut built.vertices {
                    vertex.pos = place.position(vertex.pos);
                    let [x, y, z] = vertex.normal;
                    vertex.normal = place.rotate([-y, x, z]);
                }
                built
            }));
        }
    }

    /// Check the compiled model's material slots.
    pub(super) fn fits_materials(&self, materials: &[String]) -> bool {
        self.materials.len().saturating_add(
            materials
                .iter()
                .filter(|material| !self.material_ids.contains_key(*material))
                .collect::<BTreeSet<_>>()
                .len(),
        ) <= MATERIAL_LIMIT
    }

    /// Queue one placement's collision alongside its optional batched render geometry.
    pub(super) fn add_solid(
        &mut self,
        triangles: Option<&[Triangle]>,
        place: &Placement,
        materials: &[String],
        textures: &BTreeSet<String>,
        collider: &Rc<Collider>,
    ) {
        let transform = PlacementTransform::new(place);
        if let Some(faces) = triangles {
            self.append_geometry(faces, once(transform), materials);
            self.textures.extend(textures.iter().cloned());
        }
        self.colliders.push((Rc::clone(collider), transform));
    }

    /// Check whether a batch contains collision without any visible render triangles.
    pub(super) const fn collision_only(&self) -> bool {
        self.faces.is_empty() && !self.colliders.is_empty()
    }

    /// Solve and place collision hulls after the batch has been assembled.
    #[allow(
        clippy::float_arithmetic,
        clippy::suboptimal_flops,
        reason = "map each input axis into the batch's DMX axes"
    )]
    fn collision(&self) -> Result<CollisionMesh> {
        let mut collision = CollisionMesh::default();
        let mut boxes = Vec::new();
        for job in &self.colliders {
            let source = &job.0;
            let place = &job.1;
            if source.mesh.get().is_none() {
                let mesh = source.recipe.batch_mesh(&source.model)?;
                let _prior = source.mesh.set(mesh);
            }
            let local = source
                .mesh
                .get()
                .context("Missing fitted scenery collision")?;
            let vertices: Vec<_> = local
                .vertices
                .iter()
                .map(|&position| {
                    let static_axes = if source.animated {
                        let [east, north, height] = position;
                        [north, -east, height]
                    } else {
                        position
                    };
                    let [east, north, height] = place.position(static_axes);
                    [north, -east, height]
                })
                .collect();
            let box_bounds = (local.pieces == 1 && local.faces.len() == 12)
                .then(|| BoxBounds::from_corners(&vertices))
                .flatten();
            if let Some(bounds) = box_bounds {
                boxes.push(bounds);
            } else {
                append_collision(&mut collision, vertices, &local.faces, local.pieces);
            }
        }
        for bounds in merge_boxes(boxes) {
            let mesh =
                dmx::collision_box(bounds.axes.map(|[lo, _]| lo), bounds.axes.map(|[_, hi]| hi));
            append_collision(&mut collision, mesh.vertices, &mesh.faces, mesh.pieces);
        }
        Ok(collision)
    }

    /// Partition render-only batches by material and total model geometry.
    #[allow(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        clippy::integer_division_remainder_used,
        reason = "face material indices are assigned by this batch and both chunk sizes are positive"
    )]
    pub(super) fn render_partitions(self, cap: NonZeroUsize) -> Vec<Self> {
        let triangle_budget = cap
            .get()
            .min(dmx::MAX_UNWELDED_TRIANGLES)
            .saturating_mul(BATCH_BODIES);
        let mut groups: Vec<_> = self
            .materials
            .chunks(MATERIAL_LIMIT)
            .map(|_| (vec![Self::default()], [None; MATERIAL_LIMIT]))
            .collect();
        for mut face in self.faces {
            let &mut (ref mut batches, ref mut remap) = &mut groups[face.material / MATERIAL_LIMIT];
            let mut last = batches.len() - 1;
            if batches[last].faces.len() == triangle_budget {
                batches.push(Self::default());
                remap.fill(None);
                last += 1;
            }
            let batch = &mut batches[last];
            face.material = *remap[face.material % MATERIAL_LIMIT].get_or_insert_with(|| {
                let index = batch.materials.len();
                batch.materials.push(self.materials[face.material].clone());
                index
            });
            batch.faces.push(face);
        }
        groups
            .into_iter()
            .flat_map(|(batches, _)| batches)
            .filter(|batch| !batch.faces.is_empty())
            .collect()
    }

    /// Write the region model and its deduplicated materials.
    #[allow(
        clippy::float_arithmetic,
        clippy::min_ident_chars,
        clippy::indexing_slicing,
        clippy::too_many_arguments,
        reason = "match Source axes and UVs; paths and collision surface are per model"
    )]
    pub(super) fn write(
        mut self,
        source: &Path,
        game: &Path,
        path: &str,
        stem: &str,
        surface: &str,
        cap: NonZeroUsize,
    ) -> Result<Option<(Vec<String>, bool)>> {
        let collision = self.collision()?;
        if self.faces.is_empty() && collision.pieces != 0 {
            // Source needs a reference mesh whose bounds cover the entire physics batch.
            let mut mins = [f32::INFINITY; 3];
            let mut maxs = [f32::NEG_INFINITY; 3];
            for vertex in &collision.vertices {
                for ((lo, hi), &value) in mins.iter_mut().zip(&mut maxs).zip(vertex) {
                    *lo = lo.min(value);
                    *hi = hi.max(value);
                }
            }
            let reference = dmx::collision_box(mins, maxs);
            self.faces
                .extend(reference.faces.into_iter().map(|face| Triangle {
                    vertices: face.map(|index| {
                        let [north, neg_east, height] = reference.vertices[index];
                        Vertex {
                            pos: [-neg_east, north, height],
                            normal: [0., 0., 1.],
                            uv: [0.; 2],
                        }
                    }),
                    material: 0,
                    water: false,
                    underwater: false,
                    overhead: false,
                }));
            self.materials.push(super::format_vmt(&format!(
                "\"UnlitGeneric\"\n{{\n\"$translucent\" \"1\"\n\"$alpha\" \"0\"\n\"$surfaceprop\" \"{surface}\"\n}}\n"
            )));
        }
        if self.faces.is_empty() {
            return Ok(None);
        }
        fs::create_dir_all(source)?;
        let material_dir = format!("materials/models/garryscape/{path}/{stem}");
        fs::create_dir_all(game.join(&material_dir))?;
        let mut outputs = Vec::new();
        for (index, material) in self.materials.iter().enumerate() {
            let relative = format!("{material_dir}/{index}.vmt");
            fs::write(game.join(&relative), material)?;
            outputs.push(relative);
        }
        let mut qc = format!(
            "$modelname \"garryscape/{path}/{stem}.mdl\"\n$cdmaterials \"models/garryscape/{path}/{stem}/\"\n"
        );
        if surface != "glass" {
            qc.push_str("$mostlyopaque\n");
        }
        qc.push_str("$staticprop\n");
        for (index, mut body) in dmx::render_bodies(&self.faces, cap).enumerate() {
            body.transform(|vertex| {
                let [east, north, height] = vertex.pos;
                vertex.pos = [north, -east, height];
                let [normal_east, normal_north, normal_up] = vertex.normal;
                vertex.normal = [normal_north, -normal_east, normal_up];
            });
            let name = format!("reference_{index}.dmx");
            fs::write(source.join(&name), body.encode(index, &[]))?;
            writeln!(qc, "$body scenery_{index} \"{name}\"")?;
        }
        qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
        if collision.pieces != 0 {
            collision.write(&source.join("collision.dmx"))?;
            writeln!(qc, "$surfaceprop {surface}")?;
            writeln!(
                qc,
                "$collisionmodel \"collision.dmx\" {{ $concave $weldposition -1 $maxconvexpieces {} }}",
                collision.pieces
            )?;
        }
        for entry in fs::read_dir(source)? {
            let obsolete = entry?.path();
            if obsolete
                .extension()
                .is_some_and(|extension| extension == "smd")
                && obsolete
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("reference_"))
            {
                super::remove_generated_file(&obsolete)?;
            }
        }
        fs::write(source.join("model.qc"), qc)?;
        Ok(Some((outputs, collision.pieces != 0)))
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_boxes, Batch, BoxBounds, BATCH_BODIES, MATERIAL_LIMIT};
    use crate::region::{Triangle, Vertex};
    use core::{iter, num::NonZeroUsize};

    #[test]
    fn render_partitions_keep_local_material_order() {
        let make_face = |material| Triangle {
            vertices: [Vertex {
                pos: [0.; 3],
                normal: [0., 0., 1.],
                uv: [0.; 2],
            }; 3],
            material,
            water: false,
            underwater: false,
            overhead: false,
        };
        let batch = Batch {
            materials: (0..=MATERIAL_LIMIT)
                .map(|index| index.to_string())
                .collect(),
            faces: [MATERIAL_LIMIT, 5]
                .into_iter()
                .chain(iter::repeat_n(2, BATCH_BODIES))
                .chain(iter::once(5))
                .map(make_face)
                .collect(),
            ..Batch::default()
        };
        let partitions = batch.render_partitions(NonZeroUsize::MIN);
        let actual: Vec<_> = partitions
            .iter()
            .map(|partition| {
                let materials = partition
                    .materials
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                let indices = partition
                    .faces
                    .iter()
                    .map(|face| face.material)
                    .collect::<Vec<_>>();
                (materials, indices)
            })
            .collect();
        let rest = iter::repeat_n(1, BATCH_BODIES.saturating_sub(1));
        let other_group = MATERIAL_LIMIT.to_string();
        assert_eq!(
            actual,
            [
                (vec!["5", "2"], iter::once(0).chain(rest).collect()),
                (vec!["2", "5"], vec![0, 1]),
                (vec![other_group.as_str()], vec![0]),
            ]
        );
    }

    #[test]
    #[allow(clippy::float_cmp, reason = "compare exact test geometry")]
    fn merge_boxes_preserves_gaps_and_steps() {
        let bounds = |x, y| BoxBounds {
            axes: [x, y, [0., 1.]],
        };
        let merged = merge_boxes(vec![
            bounds([0., 1.], [0., 1.]),
            bounds([1., 2.], [0., 1.]),
            bounds([3., 4.], [0., 1.]),
            bounds([0., 1.], [1., 2.]),
        ]);
        assert_eq!(merged.len(), 3);
        assert!(merged
            .iter()
            .any(|shape| shape.axes == [[0., 2.], [0., 1.], [0., 1.]]));
        assert!(merged
            .iter()
            .any(|shape| shape.axes == [[3., 4.], [0., 1.], [0., 1.]]));
        assert!(merged
            .iter()
            .any(|shape| shape.axes == [[0., 1.], [1., 2.], [0., 1.]]));
    }
}
