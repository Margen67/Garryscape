// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source export and placement manifest for offline scenery.
use super::{
    dmx::{self, EffectMotion},
    export_texture,
    scenery_batch::Batch,
    vtf,
};
use crate::{
    cache::Cache,
    model::{self, Mesh},
    region::{Triangle, Vertex},
    scenery::{model_collision, CollisionComplexity, ModelCollision, Placement},
    terrain,
    textures::{Texture, Textures},
};
use anyhow::{ensure, Context as _, Result};
use core::{array, num::NonZeroUsize};
use serde::{Deserialize, Serialize};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
/// Definition-driven modifications to a shared raw model.
struct Variant {
    /// Native per-axis scale.
    scale: [u16; 3],
    /// Local bridge terrain offsets and heading.
    contour: Option<([i32; 4], i32)>,
    /// Reflection used by the location definition.
    mirror: bool,
    /// Packed HSL replacements.
    colors: BTreeMap<u16, u16>,
    /// Shared texture names or native texture replacements.
    textures: BTreeMap<u16, u16>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
/// One scenery model and its compilation dependencies.
struct Asset {
    /// Path to the model in the installed addon.
    model: String,
    /// Source physics material.
    surface_prop: String,
    /// Whether compiled physics or placement collision is required.
    solid: bool,
    /// Optional alpha applied to a translucent pane entity.
    #[serde(skip_serializing_if = "Option::is_none")]
    render_alpha: Option<u8>,
    /// Compilation input directory relative to the namespace output root.
    source: String,
    /// Material paths relative to the namespace output root.
    materials: Vec<String>,
    /// Texture file stems used by this model.
    textures: BTreeSet<String>,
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
    /// Source pitch and roll.
    slope: [f32; 2],
    /// Whether compiled physics or placement collision is required.
    solid: bool,
    /// Optional alpha applied when spawning this pane.
    #[serde(rename = "renderAlpha", skip_serializing_if = "Option::is_none")]
    render_alpha: Option<u8>,
}

#[derive(Default, Serialize)]
/// Compiled assets and placement information for a region.
pub(crate) struct Export {
    /// Namespace-local cache directory associated with the source cache and options.
    cache: String,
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

/// Approximate RT4 texture modulation with a shared tint per model material.
#[allow(
    clippy::float_arithmetic,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::suboptimal_flops,
    clippy::indexing_slicing,
    reason = "cache color modulation and face averaging"
)]
fn model_tint(colors: &[u16], texture: Option<&Texture>) -> String {
    if colors.is_empty() {
        return String::new();
    }
    let brightness = texture.map_or(0., |image| f32::from(image.brightness)) / 256.;
    let gain = 1. + texture.map_or(0., |image| f32::from(image.boost)) / 256.;
    let mut sums = [0.; 3];
    for &color in colors {
        let hue = f32::from(color >> 10_i32) / 64. + 0.007_812_5;
        let saturation = f32::from((color >> 7_i32) & 7) / 8. + 0.0625;
        let light = f32::from(color & 127) / 128.;
        let amplitude = saturation * light.min(1. - light);
        for (sum, phase) in sums.iter_mut().zip([0., 8., 4.]) {
            let phase_coord = (hue * 12. + phase).rem_euclid(12.);
            let channel =
                light - amplitude * (phase_coord - 3.).min(9. - phase_coord).clamp(-1., 1.);
            *sum += (channel * (1. - brightness) + brightness) * gain;
        }
    }
    let [red, green, blue] = sums.map(|sum| (sum / colors.len() as f32).clamp(0., 1.));
    if [red, green, blue].map(f32::to_bits) == [1_f32.to_bits(); 3] {
        String::new()
    } else {
        format!("\"$color2\" \"[{red} {green} {blue}]\"\n")
    }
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

/// Return the unnormalized face normal so collapsed triangles can be discarded.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "native triangle cross product"
)]
fn face_normal([first, second, third]: [[f32; 3]; 3]) -> [f32; 3] {
    let [ax, ay, az] = subtract(second, first);
    let [bx, by, bz] = subtract(third, first);
    [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
}

/// Keep adjacent faces on a common texture grid for complex projections.
#[allow(
    clippy::float_arithmetic,
    reason = "convert native texture grid to repeats"
)]
fn planar_uv([east, height, north]: [f32; 3], normal: [f32; 3]) -> [f32; 2] {
    let [nx, ny, nz] = normal.map(f32::abs);
    let coords = if ny >= nx.max(nz) {
        [east, north]
    } else if nx >= nz {
        [north, height]
    } else {
        [east, height]
    };
    coords.map(|coordinate| coordinate / 128.)
}

/// A model texture and its native transparency and optional distinct color.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Binding {
    /// Cache texture used for this face.
    texture: Option<u16>,
    /// Native transparency, where 0 is opaque.
    transparency: u8,
    /// Preserve separate color groups when one texture serves different parts.
    color: Option<u16>,
}

/// Add terrain height without rotating or shearing the horizontal footprint.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "interpolate native model-local terrain offsets"
)]
fn conform([east, north, height]: [f32; 3], contour: ([i32; 4], i32), unit: f32) -> [f32; 3] {
    let (heights, heading) = contour;
    let [eastward, northward] = match heading {
        90_i32 => [-north, east],
        180_i32 => [-east, -north],
        270_i32 => [north, -east],
        _ => [east, north],
    };
    let local = [eastward, northward].map(|coord| (coord / (128. * unit) + 0.5).clamp(0., 1.));
    [
        east,
        north,
        height + terrain::hd_height(heights, local) * unit,
    ]
}

/// Transform one mesh variant and retain native cache texture assignments.
/// Measure the span of a vertical pane along its thinnest horizontal axis.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "derive pane thickness from its geometry"
)]
fn pane_depth(points: impl Iterator<Item = [f32; 3]>) -> (usize, f32, f32) {
    let [east, north] = points.fold(
        [[f32::INFINITY, f32::NEG_INFINITY]; 2],
        |mut bounds, [x, y, _]| {
            for (axis, coordinate) in bounds.iter_mut().zip([x, y]) {
                axis[0] = axis[0].min(coordinate);
                axis[1] = axis[1].max(coordinate);
            }
            bounds
        },
    );
    let thickness = |[low, high]: [f32; 2]| high - low;
    let axis = usize::from(thickness(north) < thickness(east));
    let extent = [east, north][axis];
    (axis, f32::midpoint(extent[0], extent[1]), thickness(extent))
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "decode positions, normals and texture coordinates from validated model indices"
)]
/// Convert the native mesh to Source vertices and material bindings.
fn geometry(
    mesh: &Mesh,
    variant: &Variant,
    scale: f32,
    model: u16,
    glass: Option<bool>,
) -> (Vec<Triangle>, Vec<Binding>, Vec<Vec<u16>>) {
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
        .map(|point| {
            variant
                .contour
                .map_or(point, |contour| conform(point, contour, scale * 0.5))
        })
        .collect();
    let pane_layout = (glass == Some(true)).then(|| {
        pane_depth(
            mesh.faces
                .iter()
                .filter(|face| face.transparency != 0)
                .flat_map(|face| face.indices.map(|index| points[index])),
        )
    });
    let pane_bounds: Vec<_> = mesh
        .faces
        .iter()
        .filter(|face| glass == Some(false) && face.transparency != 0)
        .map(|face| {
            let [first, second, third] = face.indices.map(|index| points[index]);
            array::from_fn::<_, 3, _>(|axis| {
                [
                    first[axis].min(second[axis]).min(third[axis]),
                    first[axis].max(second[axis]).max(third[axis]),
                ]
            })
        })
        .collect();
    let mut top_bounds = [[f32::INFINITY, f32::NEG_INFINITY]; 2];
    if model == 10089 {
        for &[east, _, north] in &mesh.vertices {
            for (bounds, coordinate) in top_bounds.iter_mut().zip([east as f32, north as f32]) {
                bounds[0] = bounds[0].min(coordinate);
                bounds[1] = bounds[1].max(coordinate);
            }
        }
    }
    let mut bindings = Vec::new();
    let mut colors = Vec::<Vec<u16>>::new();
    let mut triangles = Vec::new();
    for face in &mesh.faces {
        if glass.is_some_and(|pane| pane != (face.transparency != 0)) {
            continue;
        }
        let mut order = face.indices;
        if variant.mirror {
            order.swap(1, 2);
        }
        let mut positions = order.map(|index| points[index]);
        if pane_bounds.iter().any(|bounds| {
            positions.iter().all(|point| {
                point
                    .iter()
                    .zip(bounds)
                    .all(|(value, &[low, high])| *value >= low - 0.01 && *value <= high + 0.01)
            })
        }) {
            continue;
        }
        if let Some((axis, center, depth)) = pane_layout {
            // Move opposite pane faces outward and clear coplanar trim.
            for pos in &mut positions {
                let bias = if depth >= 1. && pos[axis] < center {
                    -0.15
                } else {
                    0.15
                };
                pos[axis] += bias;
            }
        }
        let cross = face_normal(positions);
        if cross.iter().all(|value| value.abs() < 0.0001) {
            continue;
        }
        let normal = terrain::normalize(cross);
        let stool_seat = model == 10089 && positions.iter().all(|position| position[2] >= 55. * sy);
        let cabinet_pane = glass == Some(true) && face.texture.is_none();
        let texture = if cabinet_pane {
            Some(158)
        } else if stool_seat {
            Some(73)
        } else if (model == 25171 && face.texture == Some(132))
            || (model == 41755 && face.texture == Some(225))
        {
            // This plane uses the native face colors to draw the picture over a wood texture.
            None
        } else {
            face.texture
                .map(|id| variant.textures.get(&id).copied().unwrap_or(id))
        };
        // The named assets contain underside cards used by the cache renderer.
        if matches!(model, 1570 | 1637 | 5528 | 8040 | 8157 | 36768) && normal[2] < -0.999 {
            continue;
        }
        let color = variant
            .colors
            .get(&face.color)
            .copied()
            .unwrap_or(face.color);
        let material = Binding {
            texture,
            transparency: face.transparency,
            color: (model == 1699 && texture.is_some()).then_some(color),
        };
        let binding = bindings
            .iter()
            .position(|entry| *entry == material)
            .unwrap_or_else(|| {
                let index = bindings.len();
                bindings.push(material);
                colors.push(Vec::new());
                index
            });
        colors[binding].push(color);
        let palette_uv = [
            (f32::from(color & 255) + 0.5) / 256.,
            (f32::from(color >> 8_i32) + 0.5) / 256.,
        ];
        let native_point = |index: usize| mesh.vertices[index].map(|coordinate| coordinate as f32);
        let anchor = face
            .anchor
            .filter(|indices| indices.iter().all(|&index| index < points.len()))
            .map(|indices| indices.map(native_point));
        let native_normal = face_normal(face.indices.map(native_point));
        let vertices = array::from_fn(|index| {
            let native_index = order[index];
            let point = native_point(native_index);
            let uv = if texture.is_none() {
                palette_uv
            } else if cabinet_pane {
                planar_uv(point, native_normal)
            } else if stool_seat && normal[2].abs() > 0.25 {
                let [east, _, north] = point;
                let [[min_east, max_east], [min_north, max_north]] = top_bounds;
                [
                    (east - min_east) / (max_east - min_east).max(1.),
                    (max_north - north) / (max_north - min_north).max(1.),
                ]
            } else if let Some(basis) = anchor {
                project(point, basis).unwrap_or([0.; 2])
            } else if face.projected {
                planar_uv(point, native_normal)
            } else if native_index == face.indices[0] {
                [0., 1.]
            } else if native_index == face.indices[1] {
                [1., 1.]
            } else {
                [0., 0.]
            };
            Vertex {
                pos: positions[index],
                normal,
                uv,
            }
        });
        triangles.push(Triangle {
            vertices,
            water: false,
            material: binding,
            underwater: false,
            overhead: false,
        });
    }
    (triangles, bindings, colors)
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::print_stderr,
    clippy::cognitive_complexity,
    clippy::float_arithmetic,
    reason = "export one region's model assets, material dependencies and placements together"
)]
/// Export static scenery models and their shared textures.
pub(crate) fn write(
    cache: &mut Cache,
    root: &Path,
    namespace: &str,
    region_id: &str,
    shared: &Path,
    fingerprint: u32,

    scale: f32,
    max_triangles: NonZeroUsize,

    placements: Vec<Placement>,
) -> Result<Export> {
    let model_surfaces = model_collision()?;
    let default_collision = ModelCollision::default();
    let texture_surfaces: BTreeMap<u16, String> =
        serde_json::from_str(include_str!("../../../collision/textures.json"))?;
    let cache_key = format!("{fingerprint:08x}");
    let images = root.join("materials/garryscape").join(namespace);
    fs::create_dir_all(&images)?;
    let library_lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("convert.lock"))?;
    library_lock.lock()?;
    let mut decoder = None;
    let mut groups = BTreeMap::new();
    for placement in placements {
        let key = Variant {
            scale: placement.scale,
            contour: placement.contour,
            mirror: placement.mirror,
            colors: placement.colors.clone(),
            textures: placement.textures.clone(),
        };
        groups
            .entry(placement.model)
            .or_insert_with(BTreeMap::new)
            .entry((key, placement.solid))
            .or_insert_with(Vec::new)
            .push(placement);
    }
    let mut result = Export {
        cache: cache_key.clone(),
        ..Export::default()
    };
    let mut unavailable = BTreeSet::new();
    let mut batch_textures = BTreeSet::new();
    let mut batch = Batch::default();
    for (model_id, variants) in groups {
        let _: bool = result.model_ids.insert(model_id);
        let config = model_surfaces.get(&model_id).unwrap_or(&default_collision);
        let mut mesh_cache = None;
        let path = format!("{namespace}/models/{model_id}");
        let material_root = format!("materials/models/garryscape/{path}");
        let materials = root.join(&material_root);
        fs::create_dir_all(&materials)?;
        let mut material_ids = BTreeMap::new();
        let mut next_material = 0_usize;
        for entry in fs::read_dir(&materials)? {
            let file = entry?.path();
            if let Some(index) = file
                .file_stem()
                .and_then(|name| name.to_str()?.parse::<usize>().ok())
                .filter(|_| file.extension().is_some_and(|extension| extension == "vmt"))
            {
                next_material = next_material.max(index.saturating_add(1));
                let _previous = material_ids.insert(fs::read_to_string(file)?, index);
            }
        }
        for ((variant, solid), instances) in variants {
            let parts: &[Option<bool>] = if config.surfaceprop.iter().any(|prop| prop == "glass")
                && config.surfaceprop.len() == 2
            {
                &[Some(false), Some(true)]
            } else {
                &[None]
            };
            for &glass in parts {
                let collision_enabled =
                    solid && !config.surfaceprop.iter().any(|prop| prop == "water");
                let variant_key =
                    crc32fast::hash(&serde_json::to_vec(&(&variant, collision_enabled, glass))?);
                let source = format!("modelsrc/{cache_key}/{model_id}/{variant_key:08x}");
                let source_dir = root.join(&source);
                let metadata = source_dir.join("asset.json");
                if let Some(asset) =
                    read_asset(&metadata, &source_dir, root, &images)?.filter(|asset| asset.solid)
                {
                    add_asset(&mut result, asset, &instances);
                    continue;
                }
                if mesh_cache.is_none() {
                    let data = cache
                        .file(7, u32::from(model_id), 0)
                        .with_context(|| format!("Loading model {model_id}"))?;
                    let mut mesh = model::decode(&data)
                        .with_context(|| format!("Decoding model {model_id}"))?;
                    mesh.remove_underside_cards();
                    mesh_cache = Some(mesh);
                }
                let mesh = mesh_cache
                    .as_ref()
                    .context("Missing decoded scenery model")?;
                if decoder.is_none() {
                    decoder = Some(Textures::new(cache)?);
                }
                let native = decoder
                    .as_mut()
                    .context("Missing scenery texture decoder")?;

                let (triangles, bindings, colors) =
                    geometry(mesh, &variant, scale, model_id, glass);
                if triangles.is_empty() {
                    continue;
                }
                let single_texture = bindings
                    .iter()
                    .filter_map(|binding| binding.texture)
                    .collect::<BTreeSet<_>>();
                let fallback = (single_texture.len() == 1)
                    .then(|| single_texture.first())
                    .flatten()
                    .and_then(|id| texture_surfaces.get(id));
                let native_surface = config
                    .surfaceprop
                    .first()
                    .or(fallback)
                    .map_or("concrete", String::as_str);
                let part_solid = collision_enabled && native_surface != "water";
                let surface = if !part_solid {
                    "none"
                } else if glass == Some(true) {
                    "glass"
                } else {
                    native_surface
                };
                ensure!(
                    !surface.is_empty()
                        && surface
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                    "Invalid scenery surface property {surface:?} for {model_id}"
                );
                let base_variant = variant.scale == [128; 3]
                    && variant.contour.is_none()
                    && !variant.mirror
                    && variant.colors.is_empty()
                    && variant.textures.is_empty();
                let stem = match (base_variant, part_solid) {
                    (true, _) => surface.to_owned(),
                    (false, true) => format!("{surface}_{variant_key:08x}"),
                    (false, false) => format!("{variant_key:08x}"),
                };
                let mut asset_materials = Vec::new();
                let mut asset_textures = BTreeSet::new();
                fs::create_dir_all(&source_dir)?;
                let mut names = Vec::new();
                let collision_geometry = config.collision_textures.as_ref().map(|textures| {
                    triangles
                        .iter()
                        .filter(|triangle| {
                            bindings
                                .get(triangle.material)
                                .and_then(|binding| binding.texture)
                                .is_some_and(|id| textures.contains(&id))
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                });
                let mut animated_materials = Vec::new();
                let effect = match model_id {
                    24520 => Some(EffectMotion::Jet),
                    24521 => Some(EffectMotion::Spray),
                    2255 | 36492 | 38150 => Some(EffectMotion::Flame),
                    _ => None,
                };
                for (index, (binding, face_colors)) in bindings.into_iter().zip(colors).enumerate()
                {
                    let texture = binding.texture;
                    let animated = matches!(
                        (model_id, texture),
                        (24520, Some(451))
                            | (24521, _)
                            | (2255, Some(110))
                            | (36492 | 38150, Some(111))
                    );
                    if animated {
                        animated_materials.push(index);
                    }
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
                    let _: bool = asset_textures.insert(texture_name.clone());
                    if result.textures.insert(texture_name.clone())
                        && !images.join(format!("{texture_name}.vtf")).is_file()
                    {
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
                    let image = available.and_then(|id| native.images.get(&i32::from(id)));
                    let alpha = available.is_some_and(|id| !native.is_opaque(id))
                        && image.is_some_and(|rendered| {
                            rendered.pixels.iter().any(|pixel| pixel[3] < 255)
                        });
                    let opacity = f32::from(255_u8.saturating_sub(binding.transparency)) / 255.;
                    let is_sunray = matches!(model_id, 36742 | 36743);
                    let sunray_effect;
                    let effects = match (model_id, texture) {
                        (36742 | 36743, _) => {
                            let minimum = opacity * 0.65;
                            sunray_effect = format!(
                                r#"
    "$nocull" "1"
"Proxies"
{{
"Sine"
{{
"sinePeriod" "4.5"
"sineMin" "{minimum}"
"sineMax" "{opacity}"
"resultVar" "$alpha"
}}
}}
"#
                            );
                            &sunray_effect
                        }
                        (24521, _) => "\"$translucent\" \"1\"\n\"$alpha\" \"0.65\"\n",
                        (25171 | 36462 | 41755, _) => "\"$nocull\" \"1\"\n",
                        _ if glass == Some(true) => "\"$nocull\" \"1\"\n",
                        _ => "",
                    };
                    let cutout = if model_id == 11549 {
                        format!("\"$additive\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
                    } else if matches!((model_id, texture), (2255, Some(110))) {
                        "\"$translucent\" \"1\"\n\"$additive\" \"1\"\n\"$alpha\" \"0.8\"\n"
                            .to_owned()
                    } else if model_id == 24521 {
                        String::new()
                    } else if binding.transparency != 0 {
                        format!("\"$translucent\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
                    } else if alpha {
                        "\"$alphatest\" \"1\"\n\"$alphatestreference\" \"0.01\"\n".to_owned()
                    } else {
                        String::new()
                    };
                    let color = if texture.is_some() {
                        model_tint(&face_colors, image)
                    } else {
                        String::new()
                    };
                    let shader = if model_id == 11549
                        || model_id == 24521
                        || (animated && matches!(model_id, 2255 | 36492 | 38150))
                        || is_sunray
                        || (model_id == 38150 && texture == Some(110))
                    {
                        "UnlitGeneric"
                    } else {
                        "VertexLitGeneric"
                    };
                    let material_surface = if part_solid {
                        format!("\"$surfaceprop\" \"{surface}\"\n")
                    } else {
                        String::new()
                    };
                    let material = super::format_vmt(&format!(
                        "\"{shader}\"\n{{\n\"$basetexture\" \"garryscape/{namespace}/{texture_name}\"\n{material_surface}{cutout}{color}{effects}}}\n"
                    ));
                    let material_id = match material_ids.entry(material) {
                        Entry::Occupied(entry) => *entry.get(),
                        Entry::Vacant(entry) => {
                            let identifier = next_material;
                            next_material = next_material.saturating_add(1);
                            super::publish_texture_file(
                                &materials.join(format!("{identifier}.vmt")),
                                entry.key().as_bytes(),
                            )?;
                            let _binding = entry.insert(identifier);
                            identifier
                        }
                    };
                    let name = material_id.to_string();
                    asset_materials.push(format!("{material_root}/{name}.vmt"));
                    names.push(name);
                }
                dmx::write_scenery(
                    &triangles,
                    collision_geometry.as_deref().unwrap_or(&triangles),
                    &names,
                    &source_dir,
                    &path,
                    &stem,
                    if part_solid { surface } else { "default" },
                    part_solid,
                    if glass == Some(true)
                        && pane_depth(
                            triangles
                                .iter()
                                .flat_map(|face| face.vertices.map(|vertex| vertex.pos)),
                        )
                        .2 >= 1.
                    {
                        CollisionComplexity::Auto
                    } else {
                        config.complexity
                    },
                    config.max_pieces,
                    effect
                        .filter(|_| !animated_materials.is_empty())
                        .map(|motion| (motion, animated_materials.as_slice())),
                    config.profile.map(|profile| (profile, variant.mirror)),
                    max_triangles,
                )?;
                let asset = Asset {
                    model: format!("models/garryscape/{path}/{stem}.mdl"),
                    surface_prop: surface.to_owned(),
                    solid: part_solid,
                    render_alpha: if glass == Some(true) {
                        config.glass_alpha
                    } else {
                        None
                    },
                    source,
                    materials: asset_materials,
                    textures: asset_textures,
                };
                super::publish_texture_file(&metadata, &serde_json::to_vec(&asset)?)?;
                if !part_solid {
                    batch_textures.extend(asset.textures.iter().cloned());
                    let material_contents = asset
                        .materials
                        .iter()
                        .map(|material| fs::read_to_string(root.join(material)))
                        .collect::<io::Result<Vec<_>>>()?;
                    batch.add(
                        &triangles,
                        &instances,
                        &material_contents,
                        effect
                            .filter(|_| !animated_materials.is_empty())
                            .map(|motion| (motion, animated_materials.as_slice())),
                    );
                }
                add_asset(&mut result, asset, &instances);
            }
        }
    }
    let batches = batch.partitions(max_triangles);
    if !batches.is_empty() {
        result.placements.retain(|placement| placement.solid);
    }
    for (index, partition) in batches.into_iter().enumerate() {
        let path = format!("{namespace}/regions/{region_id}");
        let stem = format!("nonsolid_{index}");
        let source = format!("regions/{region_id}/source/{stem}");
        if let Some(materials) =
            partition.write(&root.join(&source), root, &path, &stem, max_triangles)?
        {
            let model = format!("models/garryscape/{path}/{stem}.mdl");
            result.placements.push(Instance {
                model: model.clone(),
                position: [0.; 3],
                yaw: 0,
                slope: [0.; 2],
                solid: false,
                render_alpha: None,
            });
            result.materials.extend(materials.iter().cloned());
            result.models.push(Asset {
                model,
                surface_prop: "none".to_owned(),
                solid: false,
                render_alpha: None,
                source,
                materials,
                textures: batch_textures.clone(),
            });
        }
    }
    Ok(result)
}

/// Check references before reusing an already exported scenery variant.
fn read_asset(metadata: &Path, source: &Path, game: &Path, images: &Path) -> Result<Option<Asset>> {
    let Ok(data) = fs::read(metadata) else {
        return Ok(None);
    };
    let asset: Asset = serde_json::from_slice(&data)?;
    if !asset.materials.iter().all(|path| game.join(path).is_file())
        || !asset
            .textures
            .iter()
            .all(|name| images.join(format!("{name}.vtf")).is_file())
        || (asset.solid && !source.join("collision.dmx").is_file())
    {
        return Ok(None);
    }
    let Ok(qc) = fs::read_to_string(source.join("model.qc")) else {
        return Ok(None);
    };
    for line in qc
        .lines()
        .filter(|line| line.starts_with("$body ") || line.starts_with("$sequence "))
    {
        let name = line.split('"').nth(1).context("Invalid shared model QC")?;
        if !source.join(name).is_file() {
            return Ok(None);
        }
    }
    Ok(Some(asset))
}

/// Add one shared model and its region-specific spawn positions to the manifest.
fn add_asset(export: &mut Export, asset: Asset, instances: &[Placement]) {
    for instance in instances {
        export.placements.push(Instance {
            model: asset.model.clone(),
            position: instance.position,
            yaw: instance.yaw,
            slope: instance.slope,
            solid: asset.solid,
            render_alpha: asset.render_alpha,
        });
    }
    export.materials.extend(asset.materials.iter().cloned());
    export.textures.extend(asset.textures.iter().cloned());
    export.models.push(asset);
}
