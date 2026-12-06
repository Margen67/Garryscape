// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source export and placement manifest for offline scenery.
use super::{dmx, export_texture, vtf};
use crate::{
    cache::Cache,
    model::{self, Mesh},
    region::{Triangle, Vertex},
    scenery::Placement,
    terrain,
    textures::Textures,
};
use anyhow::{ensure, Context as _, Result};
use core::num::NonZeroUsize;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
/// Definition-driven modifications to a shared raw model.
struct Variant {
    /// Native per-axis scale.
    scale: [u16; 3],
    /// Reflection used by the location definition.
    mirror: bool,
    /// Packed HSL replacements.
    colors: BTreeMap<u16, u16>,
    /// Shared texture names or native texture replacements.
    textures: BTreeMap<u16, u16>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
/// One scenery model and its compilation dependencies.
struct Asset {
    /// Path to the model in the installed addon.
    model: String,
    /// Source physics material.
    surface_prop: String,
    /// Whether compiled physics or placement collision is required.
    solid: bool,
    /// Compilation input directory relative to the source root.
    source: String,
}

#[derive(Serialize)]
/// An instance of a compiled Source model.
struct Instance {
    /// Path to the model in the installed addon.
    model: String,
    /// Source coordinates relative to the region origin.
    position: [f32; 3],
    /// Source heading in degrees.
    yaw: i32,
    /// Whether compiled physics or placement collision is required.
    solid: bool,
}

#[derive(Default, Serialize)]
/// Compiled assets and placement information for a region.
pub(crate) struct Export {
    /// Model assets compiled for the region.
    models: Vec<Asset>,
    /// Scenery placements in the region.
    placements: Vec<Instance>,
    /// Paths of Source materials required by the scene.
    materials: Vec<String>,
    /// Shared texture names or native texture replacements.
    textures: BTreeSet<String>,
    #[serde(rename = "modelIds")]
    /// All referenced cache model IDs.
    model_ids: BTreeSet<u16>,
}

/// A shared palette retains the distinct HSL face colors without per-face VMTs.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "convert the cache's packed HSL colors into byte RGBA"
)]
fn palette() -> Vec<u8> {
    let mut output = Vec::with_capacity(262_144);
    for packed in 0..=u16::MAX {
        let hue = f32::from(packed >> 10_i32) / 64. + 0.007_812_5;
        let saturation = f32::from((packed >> 7_i32) & 7) / 8. + 0.0625;
        let lightness = f32::from(packed & 127) / 128.;
        let amplitude = saturation * lightness.min(1. - lightness);
        for phase in [0., 8., 4.] {
            let phase_coord = (hue * 12. + phase).rem_euclid(12.);
            let channel =
                lightness - amplitude * (phase_coord - 3.).min(9. - phase_coord).clamp(-1., 1.);
            output.push((channel * 255.).round() as u8);
        }
        output.push(255);
    }
    output
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "native model positions, normals and projected texture coordinates"
)]
/// Subtract one native position from another.
fn subtract([ax, ay, az]: [f32; 3], [bx, by, bz]: [f32; 3]) -> [f32; 3] {
    [ax - bx, ay - by, az - bz]
}

#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "native model texture coordinate projection"
)]
/// Project one model vertex onto a texture triangle.
fn project(point: [f32; 3], [origin, end_u, end_v]: [[f32; 3]; 3]) -> Option<[f32; 2]> {
    let u_axis = subtract(end_u, origin);
    let v_axis = subtract(end_v, origin);
    let delta = subtract(point, origin);
    let dot = |left: [f32; 3], right: [f32; 3]| {
        left.into_iter()
            .zip(right)
            .map(|(first, second)| first * second)
            .sum::<f32>()
    };
    let uu = dot(u_axis, u_axis);
    let uv = dot(u_axis, v_axis);
    let vv = dot(v_axis, v_axis);
    let du = dot(delta, u_axis);
    let dv = dot(delta, v_axis);
    let determinant = uu * vv - uv.powi(2);
    (determinant.abs() > 0.001).then_some({
        [
            (du * vv - dv * uv) / determinant,
            (dv * uu - du * uv) / determinant,
        ]
    })
}

/// Transform one mesh variant and retain native cache texture assignments.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::indexing_slicing,
    reason = "decode positions, normals and texture coordinates from validated model indices"
)]
fn geometry(mesh: &Mesh, variant: &Variant, scale: f32) -> (Vec<Triangle>, Vec<Option<u16>>) {
    let unit = scale * 0.5 / 128.;
    let [sx, sy, sz] = variant.scale.map(|value| unit * f32::from(value));
    let points: Vec<_> = mesh
        .vertices
        .iter()
        .map(|&[x, y, z]| {
            [
                x as f32 * sx,
                z as f32 * sz * if variant.mirror { -1. } else { 1. },
                -y as f32 * sy,
            ]
        })
        .collect();
    let mut bindings = Vec::new();
    let mut triangles = Vec::new();
    for face in &mesh.faces {
        let mut order = face.indices;
        if variant.mirror {
            order.swap(1, 2);
        }
        let [first, second, third] = order.map(|index| points[index]);
        let [ax, ay, az] = subtract(second, first);
        let [bx, by, bz] = subtract(third, first);
        let cross = [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx];
        if cross.iter().all(|value| value.abs() < 0.0001) {
            continue;
        }
        let normal = terrain::normalize(cross);
        let texture = face
            .texture
            .map(|id| variant.textures.get(&id).copied().unwrap_or(id));
        let binding = bindings
            .iter()
            .position(|entry| *entry == texture)
            .unwrap_or_else(|| {
                let index = bindings.len();
                bindings.push(texture);
                index
            });
        let color = variant
            .colors
            .get(&face.color)
            .copied()
            .unwrap_or(face.color);
        let palette_uv = [
            (f32::from(color & 255) + 0.5) / 256.,
            (f32::from(color >> 8_i32) + 0.5) / 256.,
        ];
        let anchor = face
            .anchor
            .filter(|indices| indices.iter().all(|&index| index < points.len()))
            .unwrap_or(face.indices)
            .map(|index| points[index]);
        let vertices = [first, second, third].map(|pos| {
            let uv = if texture.is_some() {
                project(pos, anchor).unwrap_or([0.; 2])
            } else {
                palette_uv
            };
            Vertex { pos, normal, uv }
        });
        triangles.push(Triangle {
            vertices,
            water: false,
            material: binding,
            underwater: false,
            overhead: false,
        });
    }
    (triangles, bindings)
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::print_stderr,
    reason = "export one region's model assets, material dependencies and placements together"
)]
/// Export static scenery models and their shared textures.
pub(crate) fn write(
    cache: &mut Cache,
    root: &Path,
    namespace: &str,
    shared: &Path,

    scale: f32,
    max_triangles: NonZeroUsize,

    placements: Vec<Placement>,
) -> Result<Export> {
    let model_surfaces: BTreeMap<u16, Option<String>> =
        serde_json::from_str(include_str!("../../../collision/models.json"))?;
    let texture_surfaces: BTreeMap<u16, String> =
        serde_json::from_str(include_str!("../../../collision/textures.json"))?;
    let images = root.join("game/materials/garryscape").join(namespace);
    let mut native = Textures::new(cache)?;
    let mut groups = BTreeMap::new();
    for placement in placements {
        let key = Variant {
            scale: placement.scale,
            mirror: placement.mirror,
            colors: placement.colors.clone(),
            textures: placement.textures.clone(),
        };
        groups
            .entry(placement.model)
            .or_insert_with(BTreeMap::new)
            .entry(key)
            .or_insert_with(Vec::new)
            .push(placement);
    }
    let mut result = Export::default();
    let mut unavailable = BTreeSet::new();
    fs::create_dir_all(&images)?;
    for (model_id, variants) in groups {
        let _: bool = result.model_ids.insert(model_id);
        let data = cache
            .file(7, u32::from(model_id), 0)
            .with_context(|| format!("Loading model {model_id}"))?;
        let mesh = model::decode(&data).with_context(|| format!("Decoding model {model_id}"))?;
        let multiple = variants.len() > 1;
        for (variant, instances) in variants {
            let (triangles, bindings) = geometry(&mesh, &variant, scale);
            if triangles.is_empty() {
                continue;
            }
            let single_texture = bindings.iter().copied().flatten().collect::<BTreeSet<_>>();
            let fallback = (single_texture.len() == 1)
                .then(|| single_texture.first())
                .flatten()
                .and_then(|id| texture_surfaces.get(id));
            let surface = model_surfaces
                .get(&model_id)
                .and_then(Option::as_ref)
                .or(fallback)
                .map_or("concrete", String::as_str);
            ensure!(
                !surface.is_empty()
                    && surface
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                "Invalid scenery surface property {surface:?} for {model_id}"
            );
            let stem = if multiple {
                format!(
                    "{surface}_{:08x}",
                    crc32fast::hash(&serde_json::to_vec(&variant)?)
                )
            } else {
                surface.to_owned()
            };
            let path = format!("{namespace}/models/{model_id}");
            let source = format!("scenery/{model_id}/{stem}");
            let source_dir = root.join("source").join(&source);
            let material_root = format!("materials/models/garryscape/{path}");
            let materials = root.join("game").join(&material_root);
            fs::create_dir_all(&source_dir)?;
            fs::create_dir_all(&materials)?;
            let mut names = Vec::new();
            for (index, texture) in bindings.into_iter().enumerate() {
                let uses_palette = texture.is_none();
                let available = texture.filter(|&id| {
                    if unavailable.contains(&id) {
                        return false;
                    }
                    if let Err(error) = native.load(cache, i32::from(id)) {
                        eprintln!("Warning: scenery texture {id} unavailable: {error:#}");
                        let _: bool = unavailable.insert(id);
                        return false;
                    }
                    true
                });
                let texture_name = available.map_or_else(
                    || if uses_palette { "_palette" } else { "_white" }.to_owned(),
                    |id| id.to_string(),
                );
                if result.textures.insert(texture_name.clone()) {
                    if let Some(texture_id) = available {
                        let id = i32::from(texture_id);
                        let image = native
                            .images
                            .get(&id)
                            .context("Missing generated scenery texture")?;
                        let _: u32 = export_texture(
                            image.pixels.as_flattened(),
                            image.size,
                            &texture_name,
                            shared,
                            &images,
                        )?;
                    } else if uses_palette {
                        fs::write(
                            images.join("_palette.vtf"),
                            vtf::encode(&palette(), [256; 2])?,
                        )?;
                    } else {
                        fs::write(images.join("_white.vtf"), vtf::encode(&[255; 4], [1; 2])?)?;
                    }
                }
                let name = if index == 0 {
                    stem.clone()
                } else {
                    format!("{stem}_{index}")
                };
                let alpha = available
                    .and_then(|id| native.images.get(&i32::from(id)))
                    .is_some_and(|image| {
                        image.pixels.iter().any(|&[_, _, _, opacity]| opacity < 255)
                    });
                let cutout = if alpha {
                    "\"$alphatest\" \"1\"\n\"$nocull\" \"1\"\n"
                } else {
                    ""
                };
                fs::write(materials.join(format!("{name}.vmt")),
                    format!("\"VertexLitGeneric\"\n{{\n\"$basetexture\" \"garryscape/{namespace}/{texture_name}\"\n\"$surfaceprop\" \"{surface}\"\n{cutout}}}\n"))?;
                result.materials.push(format!("{material_root}/{name}.vmt"));
                names.push(name);
            }
            let solid = instances.iter().any(|placement| placement.solid);
            dmx::write_scenery(
                &triangles,
                &names,
                &source_dir,
                &path,
                &stem,
                surface,
                solid,
                max_triangles,
            )?;
            let model = format!("models/garryscape/{path}/{stem}.mdl");
            for placement in instances {
                result.placements.push(Instance {
                    model: model.clone(),
                    position: placement.position,
                    yaw: placement.yaw,
                    solid: placement.solid,
                });
            }
            result.models.push(Asset {
                model,
                surface_prop: surface.to_owned(),
                solid,
                source,
            });
        }
    }
    Ok(result)
}
