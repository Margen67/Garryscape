// SPDX-License-Identifier: AGPL-3.0-or-later
//! One nonsolid scenery model per region.
use super::dmx::{EffectMotion, EFFECT_SEQUENCE};
use crate::{region::Triangle, scenery::Placement};
use anyhow::Result;
use core::{fmt::Write as _, num::NonZeroUsize};
use std::{collections::BTreeMap, fs, path::Path};

/// Geometry, materials, and moving bones for one region.
#[derive(Default)]
pub(super) struct Batch {
    /// Transformed triangles and their bone indices.
    faces: Vec<(Triangle, usize)>,
    /// Animated placements and their motion.
    effects: Vec<(Placement, EffectMotion)>,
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
    /// Append geometry for each placement, binding effects to local pivots.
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
        animation: Option<(EffectMotion, &[usize])>,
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
            let bone = animation.map_or(0, |(effect, _)| {
                self.effects.push((place.clone(), effect));
                self.effects.len()
            });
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
                let vertex_bone = if animation.is_some_and(|(_, ids)| ids.contains(&face.material))
                {
                    bone
                } else {
                    0
                };
                (built, vertex_bone)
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
        for (face, bone) in self.faces {
            let material_group = face
                .material
                .checked_div(MATERIAL_LIMIT)
                .unwrap_or_default();
            groups.entry(material_group).or_default().push((face, bone));
        }
        let face_limit = cap.get().saturating_mul(24);
        let mut result = Vec::new();
        for faces in groups.into_values() {
            for chunk in faces.chunks(face_limit) {
                let mut batch = Self::default();
                let mut bones = BTreeMap::new();
                for entry in chunk {
                    let (face, bone) = (&entry.0, entry.1);
                    let material = self
                        .materials
                        .get(face.material)
                        .expect("valid batch material");
                    let mut triangle = face.clone();
                    triangle.material =
                        *batch
                            .material_ids
                            .entry(material.clone())
                            .or_insert_with(|| {
                                let index = batch.materials.len();
                                batch.materials.push(material.clone());
                                index
                            });
                    let bone_index = if bone == 0 {
                        0
                    } else {
                        *bones.entry(bone).or_insert_with(|| {
                            if let Some(effect) = self.effects.get(bone.saturating_sub(1)) {
                                batch.effects.push(effect.clone());
                            }
                            batch.effects.len()
                        })
                    };
                    batch.faces.push((triangle, bone_index));
                }
                result.push(batch);
            }
        }
        result
    }

    /// Write the region model and its deduplicated materials.
    #[allow(
        clippy::float_arithmetic,
        clippy::indexing_slicing,
        clippy::min_ident_chars,
        clippy::many_single_char_names,
        clippy::too_many_lines,
        reason = "write Source geometry and the animated bone transforms"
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
        if self.effects.is_empty() {
            qc.push_str("$staticprop\n");
        }
        let mut header = String::from("version 1\nnodes\n0 \"root\" -1\n");
        for (index, _) in self.effects.iter().enumerate() {
            writeln!(header, "{} \"effect_{index}\" 0", index.saturating_add(1))?;
        }
        header.push_str("end\nskeleton\n");
        let mut bind = format!("{header}time 0\n0 0 0 0 0 0 0\n");
        for (index, entry) in self.effects.iter().enumerate() {
            let place = &entry.0;
            let [x, y, z] = place.position;
            writeln!(bind, "{} {x} {y} {z} 0 0 0", index.saturating_add(1))?;
        }
        bind.push_str("end\ntriangles\n");
        for (index, faces) in self.faces.chunks(cap.get()).enumerate() {
            let mut data = bind.clone();
            for entry in faces {
                let (face, bone) = (&entry.0, entry.1);
                writeln!(data, "{}", face.material)?;
                for vertex in face.vertices {
                    let [x, y, z] = vertex.pos;
                    let [nx, ny, nz] = vertex.normal;
                    let [u, v] = vertex.uv;
                    writeln!(data, "{bone} {x} {y} {z} {nx} {ny} {nz} {u} {}", 1. - v)?;
                }
            }
            data.push_str("end\n");
            fs::write(source.join(format!("reference_{index}.smd")), data)?;
            writeln!(qc, "$body scenery_{index} \"reference_{index}.smd\"")?;
        }
        if self.effects.is_empty() {
            qc.push_str("$sequence idle \"reference_0.smd\" fps 1\n");
        } else {
            let mut motion = header;
            for frame in 0_u8..=24 {
                writeln!(motion, "time {frame}\n0 0 0 0 0 0 0")?;
                for (index, entry) in self.effects.iter().enumerate() {
                    let (place, effect) = (&entry.0, entry.1);
                    let (east, north, height, heading) = effect.sample(frame);
                    let [dx, dy, dz] = rotate([-north, east, height], place);
                    let [x, y, z] = place.position;
                    writeln!(
                        motion,
                        "{} {} {} {} 0 0 {heading}",
                        index.saturating_add(1),
                        x + dx,
                        y + dy,
                        z + dz
                    )?;
                }
            }
            motion.push_str("end\n");
            fs::write(source.join("effect.smd"), motion)?;
            qc.push_str(EFFECT_SEQUENCE);
        }
        fs::write(source.join("model.qc"), qc)?;
        Ok(Some(outputs))
    }
}
