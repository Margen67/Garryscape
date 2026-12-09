// SPDX-License-Identifier: AGPL-3.0-or-later
//! Batch static scenery within a region while preserving explicit hull boundaries.
use super::dmx::{self, CollisionMesh};
use crate::{region::Triangle, scenery::Placement};
use anyhow::Result;
use core::{fmt::Write as _, num::NonZeroUsize, slice::from_ref};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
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
    /// Physics hulls of collidable placements.
    collision: CollisionMesh,
    /// Shared textures required by this solid batch.
    textures: BTreeSet<String>,
}

/// Apply Source pitch, yaw and roll to a model-space direction.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::shadow_reuse,
    clippy::min_ident_chars,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "explicit Source Euler rotation"
)]
fn rotate([x, y, z]: [f32; 3], place: &Placement) -> [f32; 3] {
    let (pitch_s, pitch_c) = place.slope[0].to_radians().sin_cos();
    let (roll_s, roll_c) = place.slope[1].to_radians().sin_cos();
    let (yaw_s, yaw_c) = (place.yaw as f32).to_radians().sin_cos();
    let (y, z) = (roll_c * y - roll_s * z, roll_s * y + roll_c * z);
    let (x, z) = (pitch_c * x + pitch_s * z, -pitch_s * x + pitch_c * z);
    [yaw_c * x - yaw_s * y, yaw_s * x + yaw_c * y, z]
}

/// Maximum material slots in one compiled scenery model.
const MATERIAL_LIMIT: usize = 64;

/// Match the transformed render mesh, using the compiled model's Source yaw.
#[allow(
    clippy::float_arithmetic,
    reason = "translate local scenery into the region"
)]
fn place_position([east, north, height]: [f32; 3], place: &Placement) -> [f32; 3] {
    let mut position = rotate([-north, east, height], place);
    for (value, offset) in position.iter_mut().zip(place.position) {
        *value += offset;
    }
    position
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
                    vertex.pos = place_position(vertex.pos, place);
                    let [x, y, z] = vertex.normal;
                    vertex.normal = rotate([-y, x, z], place);
                }
                built
            }));
        }
    }

    /// Keep all of one placement's render faces and hulls in the same model.
    pub(super) fn fits(
        &self,
        triangles: &[Triangle],
        materials: &[String],
        mesh: &CollisionMesh,
        cap: NonZeroUsize,
    ) -> bool {
        // A frame can already require the standalone panel budget. Keep ordinary
        // batches small and let those frames share a cell without dropping hulls.
        let limit = if self.collision.pieces.max(mesh.pieces) > 64 {
            320
        } else {
            64
        };
        self.collision.pieces.saturating_add(mesh.pieces) <= limit
            && self
                .collision
                .vertices
                .len()
                .saturating_add(mesh.vertices.len())
                <= 20_000
            && self.collision.faces.len().saturating_add(mesh.faces.len()) <= cap.get().min(10_000)
            && self.faces.len().saturating_add(triangles.len()) <= cap.get().saturating_mul(8)
            && self.materials.len().saturating_add(
                materials
                    .iter()
                    .filter(|material| !self.material_ids.contains_key(*material))
                    .collect::<BTreeSet<_>>()
                    .len(),
            ) <= MATERIAL_LIMIT
    }

    /// Append a complete placement with independent position indices for each hull.
    #[allow(
        clippy::float_arithmetic,
        reason = "undo the StudioMDL rotation for collision"
    )]
    pub(super) fn add_solid(
        &mut self,
        triangles: &[Triangle],
        place: &Placement,
        materials: &[String],
        textures: &BTreeSet<String>,
        collision: &CollisionMesh,
    ) {
        self.add(triangles, from_ref(place), materials);
        self.textures.extend(textures.iter().cloned());
        let start = self.collision.vertices.len();
        self.collision
            .vertices
            .extend(collision.vertices.iter().map(|&position| {
                let [east, north, height] = place_position(position, place);
                // Undo the same quarter-turn that StudioMDL applies to the render SMD.
                [north, -east, height]
            }));
        self.collision.faces.extend(
            collision
                .faces
                .iter()
                .map(|face| face.map(|index| start.saturating_add(index))),
        );
        self.collision.pieces = self.collision.pieces.saturating_add(collision.pieces);
    }

    /// Partition by the compiler's material and body limits without changing the mesh.
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        clippy::disallowed_methods,
        clippy::expect_used,
        reason = "partition validated materials by the compiler limit"
    )]
    pub(super) fn partitions(self, cap: NonZeroUsize) -> Vec<Self> {
        let mut groups = BTreeMap::<usize, Vec<_>>::new();
        for face in self.faces {
            let material_group = face
                .material
                .checked_div(MATERIAL_LIMIT)
                .unwrap_or_default();
            groups.entry(material_group).or_default().push(face);
        }
        let face_limit = cap.get().saturating_mul(24);
        let mut result = Vec::new();
        for faces in groups.into_values() {
            let mut remaining = faces.into_iter().peekable();
            while remaining.peek().is_some() {
                let mut batch = Self::default();
                for mut face in remaining.by_ref().take(face_limit) {
                    let material = self
                        .materials
                        .get(face.material)
                        .expect("valid batch material");
                    face.material =
                        *batch
                            .material_ids
                            .entry(material.clone())
                            .or_insert_with(|| {
                                let index = batch.materials.len();
                                batch.materials.push(material.clone());
                                index
                            });
                    batch.faces.push(face);
                }
                result.push(batch);
            }
        }
        result
    }

    /// Write the region model and its deduplicated materials.
    #[allow(
        clippy::float_arithmetic,
        clippy::min_ident_chars,
        clippy::too_many_arguments,
        reason = "match Source axes and UVs; paths and collision surface are per model"
    )]
    pub(super) fn write(
        self,
        source: &Path,
        game: &Path,
        path: &str,
        stem: &str,
        surface: &str,
        cap: NonZeroUsize,
    ) -> Result<Option<Vec<String>>> {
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
        let mut qc = format!("$modelname \"garryscape/{path}/{stem}.mdl\"\n$cdmaterials \"models/garryscape/{path}/{stem}/\"\n$mostlyopaque\n");
        qc.push_str("$staticprop\n");
        if self.collision.pieces == 0 {
            let header = "version 1\nnodes\n0 \"root\" -1\nend\nskeleton\ntime 0\n0 0 0 0 0 0 0\nend\ntriangles\n";
            for (index, faces) in self.faces.chunks(cap.get()).enumerate() {
                let mut body = header.to_owned();
                for face in faces {
                    writeln!(body, "{}", face.material)?;
                    for vertex in face.vertices {
                        let [x, y, z] = vertex.pos;
                        let [nx, ny, nz] = vertex.normal;
                        let [tex_u, tex_v] = vertex.uv;
                        // StudioMDL applies a quarter turn to SMD positions and normals.
                        let (east, north) = (y, -x);
                        let (normal_east, normal_north) = (ny, -nx);
                        writeln!(
                            body,
                            "0 {east} {north} {z} {normal_east} {normal_north} {nz} {tex_u} {}",
                            1. - tex_v
                        )?;
                    }
                }
                body.push_str("end\n");
                let name = format!("reference_{index}.smd");
                fs::write(source.join(&name), body)?;
                writeln!(qc, "$body scenery_{index} \"{name}\"")?;
            }
            qc.push_str("$sequence idle \"reference_0.smd\" fps 1\n");
        } else {
            for (index, faces) in self.faces.chunks(cap.get()).enumerate() {
                let mut part = faces.to_vec();
                for vertex in part.iter_mut().flat_map(|face| &mut face.vertices) {
                    let [east, north, height] = vertex.pos;
                    vertex.pos = [north, -east, height];
                    let [normal_east, normal_north, normal_up] = vertex.normal;
                    vertex.normal = [normal_north, -normal_east, normal_up];
                }
                let name = format!("reference_{index}.dmx");
                fs::write(source.join(&name), dmx::named_body(&part, index, &[], true))?;
                writeln!(qc, "$body scenery_{index} \"{name}\"")?;
            }
            qc.push_str("$sequence idle \"reference_0.dmx\" fps 1\n");
            self.collision.counts().check(stem)?;
            self.collision.write(&source.join("collision.dmx"))?;
            writeln!(qc, "$surfaceprop {surface}")?;
            writeln!(qc,
                "$collisionmodel \"collision.dmx\" {{ $concave $weldposition -1 $maxconvexpieces {} }}",
                self.collision.pieces)?;
        }
        fs::write(source.join("model.qc"), qc)?;
        Ok(Some(outputs))
    }
}
