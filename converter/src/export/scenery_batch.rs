// SPDX-License-Identifier: AGPL-3.0-or-later
//! Batch static nonsolid scenery within a region.
use crate::{region::Triangle, scenery::Placement};
use anyhow::Result;
use core::{fmt::Write as _, num::NonZeroUsize};
use std::{collections::BTreeMap, fs, path::Path};

/// Static geometry and materials for one region.
#[derive(Default)]
pub(super) struct Batch {
    /// Transformed triangles.
    faces: Vec<Triangle>,
    /// Unique material definitions in binding order.
    materials: Vec<String>,
    /// Map material definitions to their binding indices.
    material_ids: BTreeMap<String, usize>,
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

impl Batch {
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
                    let [x, y, z] = vertex.pos;
                    vertex.pos = rotate([-y, x, z], place);
                    for (value, offset) in vertex.pos.iter_mut().zip(place.position) {
                        *value += offset;
                    }
                    let [x, y, z] = vertex.normal;
                    vertex.normal = rotate([-y, x, z], place);
                }
                built
            }));
        }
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
        const MATERIAL_LIMIT: usize = 64;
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
        reason = "SMD stores bottom-origin UVs"
    )]
    pub(super) fn write(
        self,
        source: &Path,
        game: &Path,
        path: &str,
        stem: &str,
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
        fs::write(source.join("model.qc"), qc)?;
        Ok(Some(outputs))
    }
}
