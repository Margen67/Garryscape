// SPDX-License-Identifier: AGPL-3.0-or-later
//! Source export and placement manifest for offline scenery.
use super::{
    dmx,
    scenery_batch::{Batch, PlacementTransform},
    scenery_caps, TextureWriter,
};
use crate::{
    animation::Sequence,
    binary::Reader,
    cache::Cache,
    model::{self, Mesh},
    region::{Triangle, Vertex},
    scenery::{CollisionComplexity, ModelCollision, Placement, SolidMode, VisualCaps},
    terrain,
    textures::{Texture, Textures},
};
use anyhow::{ensure, Context as _, Result};
use core::{array, iter::once, mem, num::NonZeroUsize, slice::from_ref};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    rc::Rc,
};

/// Contact effect on a textured scenery face.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Hazard {
    /// Health removed per contact interval.
    amount: f32,
    /// Seconds between hits.
    interval: f32,
    /// Damage category from the shared rules.
    #[serde(rename = "type")]
    kind: DamageKind,
}

/// Supported contact damage types.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum DamageKind {
    /// Fire and hot embers.
    FireDamage,
}

/// Model-space or placed face carrying a contact effect.
#[derive(Serialize, Deserialize)]
struct Contact {
    /// Triangle corners.
    points: [[f32; 3]; 3],
    /// Applied effect.
    effect: Hazard,
}

/// Cached geometry used by the scenery batch builder.
pub(crate) const BATCH_GEOMETRY_FILE: &str = "batch.bin";

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
/// Definition-driven modifications to a shared raw model.
struct Variant {
    /// Cache-defined idle sequence for this placement.
    animation: Option<u16>,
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
    /// Contact effects before and after placement respectively.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contacts: Vec<Contact>,
    /// Path to the model in the installed addon.
    model: String,
    /// Source physics material.
    surface_prop: String,
    /// Whether compiled physics or placement collision is required.
    solid: bool,
    /// Whether this variant is only used as batch input.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    batch_only: bool,
    /// Compilation input directory relative to the namespace output root.
    source: String,
    /// Cache sequence compiled into this model, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    animation: Option<u16>,
    /// Material paths relative to the namespace output root.
    materials: Vec<String>,
    /// Source catalog used to materialize standalone VMTs on demand.
    #[serde(skip_serializing_if = "Option::is_none")]
    material_catalog: Option<String>,
    /// Texture file stems used by this model.
    textures: BTreeSet<String>,
}

/// Cached local geometry used to assemble scenery batches across multiple regions.
struct BatchGeometry {
    /// Render triangles with indices into the asset's materials.
    triangles: Vec<Triangle>,
    /// Unsolved collision shared by solid placements of this variant.
    collision: Option<dmx::SceneryCollision>,
}

/// Cache format prefix for reusable scenery geometry.
const BATCH_HEADER: &[u8] = b"garryscape-batch\x02";

/// Three vertices with eight 32-bit components, a material ID, and a flags byte.
const TRIANGLE_BYTES: usize = 101;

/// Decode packed triangles with bounds checks before allocating storage.
fn read_batch_triangles(reader: &mut Reader<'_>) -> Result<Vec<Triangle>> {
    let count = usize::try_from(reader.u32()?)?;
    let bytes = reader.take(
        count
            .checked_mul(TRIANGLE_BYTES)
            .context("Oversized scenery batch")?,
    )?;
    bytes
        .as_chunks::<TRIANGLE_BYTES>()
        .0
        .iter()
        .map(|record| {
            let mut triangle = Reader::new(record);
            let mut vertex = || -> Result<Vertex> {
                let mut value = || Ok::<_, anyhow::Error>(f32::from_bits(triangle.u32()?));
                Ok(Vertex {
                    pos: [value()?, value()?, value()?],
                    normal: [value()?, value()?, value()?],
                    uv: [value()?, value()?],
                })
            };
            let vertices = [vertex()?, vertex()?, vertex()?];
            let material = usize::try_from(triangle.u32()?)?;
            let flags = triangle.u8()?;
            ensure!(flags & !0b111 == 0, "Unknown scenery batch triangle flags");
            Ok(Triangle {
                vertices,
                material,
                water: flags & 1 != 0,
                underwater: flags & 2 != 0,
                overhead: flags & 4 != 0,
            })
        })
        .collect()
}

/// Read the versioned mesh cache and its small collision fitting recipe.
fn read_batch(path: &Path, materials: usize, solid: bool) -> Result<BatchGeometry> {
    let bytes = fs::read(path)?;
    let payload = bytes
        .strip_prefix(BATCH_HEADER)
        .context("Unknown scenery batch cache version")?;
    let mut reader = Reader::new(payload);
    ensure!(
        reader.u8()? == u8::from(solid),
        "Unexpected collision flag in scenery batch"
    );
    let triangles = read_batch_triangles(&mut reader)?;
    ensure!(
        triangles
            .iter()
            .all(|triangle| triangle.material < materials),
        "Unknown material ID in scenery batch"
    );
    let collision = if solid {
        let collision_triangles = read_batch_triangles(&mut reader)?;
        let (complexity, max_pieces, profile, prisms) = serde_json::from_slice(
            payload
                .get(reader.position..)
                .context("Missing scenery batch collision recipe")?,
        )?;
        Some(dmx::SceneryCollision {
            triangles: collision_triangles,
            complexity,
            max_pieces,
            profile,
            prisms,
        })
    } else {
        reader.finish()?;
        None
    };
    Ok(BatchGeometry {
        triangles,
        collision,
    })
}

/// Store exact float bits, leaving only the small fitting recipe in JSON.
#[allow(
    clippy::big_endian_bytes,
    reason = "match the packed batch reader's byte order"
)]
fn write_batch(path: &Path, geometry: &BatchGeometry) -> Result<()> {
    let mut bytes = BATCH_HEADER.to_vec();
    bytes.push(u8::from(geometry.collision.is_some()));
    let collision_triangles = geometry
        .collision
        .iter()
        .map(|collision| &collision.triangles);
    for mesh in once(&geometry.triangles).chain(collision_triangles) {
        bytes.reserve(mesh.len().saturating_mul(TRIANGLE_BYTES));
        bytes.extend_from_slice(&u32::try_from(mesh.len())?.to_be_bytes());
        for face in mesh {
            for vertex in face.vertices {
                for value in vertex.pos.into_iter().chain(vertex.normal).chain(vertex.uv) {
                    bytes.extend_from_slice(&value.to_bits().to_be_bytes());
                }
            }
            bytes.extend_from_slice(&u32::try_from(face.material)?.to_be_bytes());
            bytes.push(
                u8::from(face.water)
                    | (u8::from(face.underwater) << 1_u32)
                    | (u8::from(face.overhead) << 2_u32),
            );
        }
    }
    if let Some(collision) = geometry.collision.as_ref() {
        serde_json::to_writer(
            &mut bytes,
            &(
                collision.complexity,
                collision.max_pieces,
                collision.profile,
                &collision.prisms,
            ),
        )?;
    }
    super::publish_texture_file(path, &bytes)
}

/// Solid batches share one surface, player clipping behavior, and visibility cell.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct SolidGroup {
    /// Source collision material.
    surface: String,
    /// Whether players can pass through this batch.
    passable: bool,
    /// Region-space grid coordinates for visibility culling.
    cell: [i32; 2],
}

#[derive(Default)]
/// Geometry for the static render and collision batches in one region.
struct Batches {
    /// Render-only scenery batches.
    nonsolid: Batch,
    /// Textures used by the render-only batches.
    nonsolid_textures: BTreeSet<String>,
    /// Solid batches grouped by physics material, player clipping and cell.
    solid: BTreeMap<SolidGroup, Vec<Batch>>,
}

impl Batches {
    /// Place a prepared variant in the region's solid or render-only batches.
    fn add_geometry<'placement>(
        &mut self,
        asset: &Asset,
        geometry: BatchGeometry,
        instances: &'placement [Placement],
        materials: &[String],
    ) -> Result<Vec<&'placement Placement>> {
        if let Some(recipe) = geometry.collision {
            self.add_solid(asset, &geometry.triangles, recipe, instances, materials)
        } else {
            self.nonsolid_textures
                .extend(asset.textures.iter().cloned());
            self.nonsolid.add(&geometry.triangles, instances, materials);
            Ok(Vec::new())
        }
    }

    /// Add eligible placements to the matching collision batch.
    #[allow(
        clippy::float_arithmetic,
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "finite region coordinates are quantized into visibility cells"
    )]
    fn add_solid<'placement>(
        &mut self,
        asset: &Asset,
        triangles: &[Triangle],
        recipe: dmx::SceneryCollision,
        instances: &'placement [Placement],
        materials: &[String],
    ) -> Result<Vec<&'placement Placement>> {
        let can_batch_render = can_batch_solid(asset.animation, materials);
        let render_materials = if can_batch_render { materials } else { &[] };
        let collision = Rc::new(super::scenery_batch::Collider::new(
            asset.model.clone(),
            asset.animation.is_some(),
            recipe,
        ));
        for place in instances {
            let [east, north, _] = place.position;
            let cell = [east, north].map(|coord| (coord / 512.).floor() as i32);
            let batches = self
                .solid
                .entry(SolidGroup {
                    surface: asset.surface_prop.clone(),
                    passable: place.passable_to_players,
                    cell,
                })
                .or_default();
            if batches
                .last()
                .is_none_or(|batch| !batch.fits_materials(render_materials))
            {
                batches.push(Batch::default());
            }
            batches
                .last_mut()
                .context("Missing solid scenery batch")?
                .add_solid(
                    can_batch_render.then_some(triangles),
                    place,
                    render_materials,
                    &asset.textures,
                    &collision,
                );
        }
        Ok(if can_batch_render {
            Vec::new()
        } else {
            instances.iter().collect()
        })
    }
}

/// Check whether a solid variant can share a render model with its batch.
fn can_batch_solid(animation: Option<u16>, materials: &[String]) -> bool {
    animation.is_none() && Batch::default().fits_materials(materials)
}

/// The numbered Source material definitions for one cache model.
#[rustc_unchecked_type_alias]
type MaterialCatalog = BTreeMap<usize, String>;

/// Recover the material catalog from existing VMTs if its metadata is missing.
fn read_material_catalog(path: &Path, directory: &Path) -> Result<MaterialCatalog> {
    match fs::read(path) {
        Ok(bytes) => return Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut catalog = MaterialCatalog::new();
    let Ok(entries) = fs::read_dir(directory) else {
        return Ok(catalog);
    };
    for entry in entries {
        let file = entry?.path();
        if let Some(index) = file
            .file_stem()
            .and_then(|name| name.to_str()?.parse::<usize>().ok())
            .filter(|_| file.extension().is_some_and(|extension| extension == "vmt"))
        {
            let _prior = catalog.insert(index, fs::read_to_string(file)?);
        }
    }
    Ok(catalog)
}

/// Look up the definitions referred to by a standalone variant's DMX.
fn material_contents(catalog: &MaterialCatalog, asset: &Asset) -> Option<Vec<String>> {
    asset
        .materials
        .iter()
        .map(|material| {
            let index = Path::new(material)
                .file_stem()?
                .to_str()?
                .parse::<usize>()
                .ok()?;
            catalog.get(&index).cloned()
        })
        .collect()
}

#[derive(Serialize)]
/// An instance of a compiled Source model.
#[serde(rename_all = "camelCase")]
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
    /// Whether this physics batch has no visible geometry.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    collision_only: bool,
    /// Whether players can move through the physics mesh.
    passable_to_players: bool,
}

/// Native ladder origin and climb range for batched geometry.
#[derive(Serialize)]
struct Ladder {
    /// Origin relative to the region.
    position: [f32; 3],
    /// Horizontal model direction.
    yaw: i32,
    /// Climb range relative to the origin.
    heights: [f32; 2],
}

#[derive(Default, Serialize)]
/// Compiled assets and placement information for a region.
pub(crate) struct Export {
    /// Contact effects before and after placement respectively.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contacts: Vec<Contact>,
    /// Namespace-local cache directory associated with the source cache and options.
    cache: String,
    /// Model assets compiled for the region.
    models: Vec<Asset>,
    /// Scenery placements in the region.
    placements: Vec<Instance>,
    /// Climb entities independent of the ladder's rendered model.
    ladders: Vec<Ladder>,
    /// Paths of Source materials required by the scene.
    materials: Vec<String>,
    /// Shared texture names or native texture replacements.
    textures: BTreeSet<String>,
    #[serde(rename = "modelIds")]
    /// All referenced cache model IDs.
    model_ids: BTreeSet<u16>,
    /// Native model ID and position for each scenery placement, including batched props.
    #[serde(rename = "modelLabels")]
    model_labels: Vec<(u16, [f32; 3], BTreeSet<String>)>,
    /// Accumulate every exported part at each native placement before batching.
    #[serde(skip)]
    label_surfaces: BTreeMap<(u16, [u32; 3]), BTreeSet<String>>,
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
pub(super) fn palette() -> Vec<u8> {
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
    /// The original texture calls for a backface, even if this variant replaces it.
    backface: bool,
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

/// Inherit a surface when every cache texture maps to the same physics material.
fn common_texture_surface(
    mut texture_ids: impl Iterator<Item = u16>,
    surfaces: &BTreeMap<i32, String>,
) -> Option<&String> {
    let first = surfaces.get(&i32::from(texture_ids.next()?))?;
    texture_ids
        .all(|id| surfaces.get(&i32::from(id)) == Some(first))
        .then_some(first)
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

/// Render and collide with one material group of a mesh.
#[derive(Clone, Copy)]
enum Part {
    /// A model with one surface.
    Whole,
    /// The frame or the translucent panes.
    Glass(bool),
    /// The primary or secondary texture group.
    Textures(bool),
}

/// Detect illustrations whose native face colors carry the image on a planar sheet.
#[allow(
    clippy::type_complexity,
    reason = "bounds and native color buckets tracked for each candidate texture"
)]
fn illustration_textures(mesh: &Mesh) -> BTreeSet<u16> {
    let mut candidates = BTreeMap::<u16, ([[i32; 2]; 3], BTreeSet<u16>, usize)>::new();
    for face in &mesh.faces {
        let Some(texture) = face.texture.filter(|_| face.transparency == 0) else {
            continue;
        };
        let &mut (ref mut bounds, ref mut colors, ref mut count) = candidates
            .entry(texture)
            .or_insert_with(|| ([[i32::MAX, i32::MIN]; 3], BTreeSet::new(), 0));
        for point in face
            .indices
            .iter()
            .filter_map(|&index| mesh.vertices.get(index))
        {
            for (&mut [ref mut low, ref mut high], &coord) in bounds.iter_mut().zip(point) {
                *low = (*low).min(coord);
                *high = (*high).max(coord);
            }
        }
        let _new_color = colors.insert(face.color >> 7_i32);
        *count = count.saturating_add(1);
    }
    candidates
        .into_iter()
        .filter_map(|(texture, (bounds, colors, count))| {
            let [width, height, depth] = bounds.map(|[lo, hi]| hi.saturating_sub(lo));
            let mut dimensions = [width, height, depth];
            dimensions.sort_unstable();
            let [thickness, span, _] = dimensions;
            (count >= 64 && colors.len() >= 3 && thickness <= 1_i32 && span >= 16_i32)
                .then_some(texture)
        })
        .collect()
}

/// Recognize color boundaries that are stronger than shading steps on one material.
fn detail_contrast(first: u16, second: u16) -> bool {
    let components = |color: u16| (color >> 10_i32, (color >> 7_i32) & 7, color & 127);
    let (first_hue, first_sat, first_light) = components(first);
    let (second_hue, second_sat, second_light) = components(second);
    let hue_gap = first_hue.abs_diff(second_hue);
    let hue_distance = hue_gap.min(64_u16.saturating_sub(hue_gap));
    let light_distance = first_light.abs_diff(second_light);
    light_distance >= 48
        || (first_light.min(second_light) >= 12
            && ((first_sat.min(second_sat) >= 4 && hue_distance >= 3)
                || first_sat.abs_diff(second_sat) >= 4))
}

/// Preserve distinct authored colors without turning small shading differences into materials.
fn detail_tints(mesh: &Mesh, variant: &Variant, config: &ModelCollision) -> BTreeSet<u16> {
    let mut groups = BTreeMap::<u16, BTreeSet<u16>>::new();
    let mut materials = BTreeSet::new();
    for face in &mesh.faces {
        let Some(native_id) = face.texture.filter(|_| face.transparency != u8::MAX) else {
            continue;
        };
        let texture = variant
            .textures
            .get(&native_id)
            .copied()
            .unwrap_or(native_id);
        let color = variant
            .colors
            .get(&face.color)
            .copied()
            .unwrap_or(face.color);
        let explicit = config.tint_textures.contains(&texture);
        let _material = materials.insert((
            texture,
            face.transparency,
            explicit.then_some((color & !7) | 4),
        ));
        if face.transparency == 0 && !explicit {
            let _tint = groups.entry(texture).or_default().insert(color);
        }
    }
    let mut candidates = Vec::new();
    for (texture, colors) in groups {
        let hues = colors
            .iter()
            .map(|color| color >> 7_i32)
            .collect::<BTreeSet<_>>();
        let lightness = colors
            .iter()
            .map(|color| color & 127)
            .collect::<BTreeSet<_>>();
        let span = lightness
            .last()
            .zip(lightness.first())
            .map_or(0, |(hi, lo)| hi.saturating_sub(*lo));
        if colors.iter().any(|&first| {
            colors
                .range(first..)
                .any(|&second| detail_contrast(first, second))
        }) {
            let extra = colors
                .iter()
                .map(|color| detail_tint(*color))
                .collect::<BTreeSet<_>>()
                .len()
                .saturating_sub(1);
            candidates.push((hues.len(), span, texture, extra));
        }
    }
    candidates.sort_unstable_by(|left, right| right.cmp(left));
    // Reserve one binding for untextured faces and limit the additional draw calls.
    let mut remaining = super::scenery_batch::MATERIAL_LIMIT
        .saturating_sub(materials.len().saturating_add(1))
        .min(4);
    let mut selected = BTreeSet::new();
    for (_, _, texture, extra) in candidates {
        if extra != 0 && extra <= remaining {
            remaining = remaining.saturating_sub(extra);
            let _added = selected.insert(texture);
        }
    }
    selected
}

/// Retain native hue and saturation and group nearby lightness values.
const fn detail_tint(color: u16) -> u16 {
    (color & !15) | 8
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::cognitive_complexity,
    reason = "decode positions, normals and texture coordinates from validated model indices"
)]
/// Convert the native mesh to Source vertices and material bindings.
fn geometry(
    mesh: &Mesh,
    variant: &Variant,
    scale: f32,
    model: u16,
    part: Part,
    config: &ModelCollision,
    colored: &BTreeSet<u16>,
    reference_vertices: &[[i32; 3]],
) -> (Vec<Triangle>, Vec<Binding>, Vec<Vec<u16>>) {
    let glass = if let Part::Glass(pane) = part {
        Some(pane)
    } else {
        None
    };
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
    let pane_layout = (glass == Some(true) && !config.native_pane_sides).then(|| {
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
        for &[east, _, north] in mesh
            .faces
            .iter()
            .filter(|face| face.texture == Some(245))
            .flat_map(|face| face.indices.iter().map(|&index| &reference_vertices[index]))
        {
            for (bounds, coordinate) in top_bounds.iter_mut().zip([east as f32, north as f32]) {
                bounds[0] = bounds[0].min(coordinate);
                bounds[1] = bounds[1].max(coordinate);
            }
        }
    }
    let mut bindings = Vec::new();
    let mut colors = Vec::<Vec<u16>>::new();
    let mut triangles = Vec::new();
    let mut source_corners = Vec::new();
    let mut pane_triangles = BTreeSet::new();
    let mut two_sided_faces = BTreeSet::new();
    let illustrations = illustration_textures(mesh);
    for face in &mesh.faces {
        if face.transparency == u8::MAX
            || glass.is_some_and(|pane| pane != (face.transparency != 0))
            || matches!(part, Part::Textures(secondary) if face.texture.is_some_and(|id| {
                config.separate_textures.as_ref().is_some_and(|textures| textures.contains(&id))
            }) != secondary)
        {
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
            if depth < 1. {
                // Thin cache panes often have the same triangles on both faces.
                // Draw each projected triangle once and keep both view sides visible.
                let mut projected = positions.map(|mut point| {
                    point[axis] = 0.;
                    point.map(|coordinate| {
                        if coordinate.abs() > 0. {
                            coordinate.to_bits()
                        } else {
                            0
                        }
                    })
                });
                projected.sort_unstable();
                if !pane_triangles.insert(projected) {
                    continue;
                }
                for pos in &mut positions {
                    pos[axis] = center + 0.15;
                }
            }
            // Move opposite pane faces outward and clear coplanar trim.
            for pos in &mut positions {
                let bias = if depth >= 1. && pos[axis] < center {
                    -0.15
                } else {
                    0.15
                };
                if depth >= 1. {
                    pos[axis] += bias;
                }
            }
        }
        if config.two_sided
            && face
                .texture
                .is_some_and(|id| config.smooth_textures.contains(&id))
        {
            let mut key = order.map(|index| reference_vertices[index]);
            key.sort_unstable();
            if !two_sided_faces.insert((face.texture, key)) {
                continue;
            }
        }
        let cross = face_normal(positions);
        if cross.iter().all(|value| value.abs() < 0.0001) {
            continue;
        }
        let normal = terrain::normalize(cross);
        let stool_seat = model == 10089 && face.texture == Some(245);
        let cabinet_pane = glass == Some(true) && face.texture.is_none();
        let texture = if cabinet_pane {
            Some(158)
        } else if stool_seat {
            Some(245)
        } else if (model == 25171 && face.texture == Some(225))
            || (model == 41755 && face.texture == Some(225))
            || face.texture.is_some_and(|id| {
                config.flat_color_textures.contains(&id) || illustrations.contains(&id)
            })
        {
            // This plane uses the native face colors to draw the picture over a wood texture.
            None
        } else {
            face.texture
                .map(|id| variant.textures.get(&id).copied().unwrap_or(id))
        };
        let color = variant
            .colors
            .get(&face.color)
            .copied()
            .unwrap_or(face.color);
        let material = Binding {
            texture,
            backface: face
                .texture
                .is_some_and(|id| config.two_sided_textures.contains(&id)),
            transparency: if texture.is_some_and(|id| config.opaque_textures.contains(&id)) {
                0
            } else {
                face.transparency
            },
            color: (model == 1699 && texture.is_some())
                .then_some(color)
                .or_else(|| {
                    texture
                        .filter(|id| config.tint_textures.contains(id))
                        .map(|_| (color & !7) | 4)
                })
                .or_else(|| {
                    texture
                        .filter(|id| face.transparency == 0 && colored.contains(id))
                        .map(|_| detail_tint(color))
                }),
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
                let seat = [
                    (east - min_east) / (max_east - min_east).max(1.),
                    (max_north - north) / (max_north - min_north).max(1.),
                ];
                // Fit the octagonal seat inside the original texture's opaque growth rings.
                [
                    (seat[0] - 0.5).mul_add(0.8, 0.476_562_5),
                    (seat[1] - 0.5).mul_add(0.8, 0.507_812_5),
                ]
            } else if let Some(uv) = face.uv {
                uv[if variant.mirror && index != 0 {
                    3_usize - index
                } else {
                    index
                }]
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
        if !config.smooth_textures.is_empty() {
            source_corners.push(order);
        }
        triangles.push(Triangle {
            vertices,
            water: false,
            material: binding,
            underwater: false,
            overhead: false,
        });
    }
    if !config.smooth_textures.is_empty() {
        smooth_normals(
            &mut triangles,
            &bindings,
            &config.smooth_textures,
            &source_corners,
            reference_vertices,
        );
    }
    (triangles, bindings, colors)
}

/// Average normals across welded cloth vertices and preserve material boundaries.
#[allow(
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    reason = "sum weighted face normals for the native cloth mesh"
)]
fn smooth_normals(
    triangles: &mut [Triangle],
    bindings: &[Binding],
    textures: &[u16],
    corners: &[[usize; 3]],
    reference: &[[i32; 3]],
) {
    let selected = |triangle: &Triangle| {
        bindings
            .get(triangle.material)
            .and_then(|binding| binding.texture)
            .filter(|texture| textures.contains(texture))
    };
    let mut normals = BTreeMap::<_, [f32; 3]>::new();
    for (triangle, &indices) in triangles.iter().zip(corners) {
        if let Some(texture) = selected(triangle) {
            let weight = face_normal(triangle.vertices.map(|vertex| vertex.pos));
            for index in indices {
                let sum = normals.entry((texture, reference[index])).or_default();
                for (component, area) in sum.iter_mut().zip(weight) {
                    *component += area;
                }
            }
        }
    }
    for (triangle, &indices) in triangles.iter_mut().zip(corners) {
        if let Some(texture) = selected(triangle) {
            for (vertex, index) in triangle.vertices.iter_mut().zip(indices) {
                if let Some(&normal) = normals.get(&(texture, reference[index])) {
                    let facing: f32 = normal
                        .into_iter()
                        .zip(vertex.normal)
                        .map(|(sum, face)| sum * face)
                        .sum();
                    if facing > 0.0001 {
                        vertex.normal = terrain::normalize(normal);
                    }
                }
            }
        }
    }
}

/// Unify the material IDs used across native poses of one model.
#[allow(
    clippy::indexing_slicing,
    reason = "the geometry generator supplies matching faces and bindings"
)]
fn merge_pose_materials(
    triangles: &mut [Triangle],
    pose_bindings: Vec<Binding>,
    pose_colors: Vec<Vec<u16>>,
    bindings: &mut Vec<Binding>,
    colors: &mut Vec<Vec<u16>>,
) {
    let ids: Vec<_> = pose_bindings
        .into_iter()
        .zip(pose_colors)
        .map(|(binding, mut face_colors)| {
            if let Some(index) = bindings.iter().position(|entry| *entry == binding) {
                colors[index].append(&mut face_colors);
                index
            } else {
                let index = bindings.len();
                bindings.push(binding);
                colors.push(face_colors);
                index
            }
        })
        .collect();
    for triangle in triangles {
        triangle.material = ids[triangle.material];
    }
}

/// Compact render material indices and discard bindings with no emitted faces.
#[allow(
    clippy::indexing_slicing,
    reason = "face indices are created from these bindings"
)]
fn used_render_materials(
    triangles: &mut [Triangle],
    frames: &mut [(u16, Vec<Triangle>)],
    bindings: Vec<Binding>,
    colors: Vec<Vec<u16>>,
) -> (Vec<Binding>, Vec<Vec<u16>>) {
    let mut render = if frames.is_empty() {
        triangles.iter_mut().collect::<Vec<_>>()
    } else {
        frames.iter_mut().flat_map(|frame| &mut frame.1).collect()
    };
    let used: BTreeSet<_> = render.iter().map(|face| face.material).collect();
    let mut indices = vec![0; bindings.len()];
    let mut kept_bindings = Vec::new();
    let mut kept_colors = Vec::new();
    for (index, (binding, face_colors)) in bindings.into_iter().zip(colors).enumerate() {
        if used.contains(&index) {
            indices[index] = kept_bindings.len();
            kept_bindings.push(binding);
            kept_colors.push(face_colors);
        }
    }
    for face in &mut render {
        face.material = indices[face.material];
    }
    (kept_bindings, kept_colors)
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::print_stderr,
    clippy::cognitive_complexity,
    clippy::float_arithmetic,
    reason = "export one region's model assets, material dependencies and placements together"
)]
/// Export scenery models, native animations and shared textures.
pub(crate) fn write(
    cache: &mut Cache,
    root: &Path,
    namespace: &str,
    region_id: &str,
    shared: &Path,
    fingerprint: u32,

    scale: f32,
    max_triangles: NonZeroUsize,
    skip_collision: bool,
    preview_model: Option<&str>,
    placements: Vec<Placement>,
    model_surfaces: &BTreeMap<u16, ModelCollision>,
    native: &mut Textures,
    texture_surfaces: &BTreeMap<i32, String>,
    texture_writer: &mut TextureWriter,
) -> Result<Export> {
    let default_collision = ModelCollision::default();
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
    let mut groups = BTreeMap::new();
    let hazards: BTreeMap<u16, Hazard> =
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/damage.json")))?;
    let mut result = Export {
        cache: cache_key.clone(),
        ..Export::default()
    };
    for mut placement in placements {
        if skip_collision {
            placement.solid = false;
        } else {
            if let Some(heights) = placement.ladder {
                result.ladders.push(Ladder {
                    position: placement.position,
                    yaw: placement.yaw,
                    heights,
                });
            }
            // Cache doors and climbable ladders already allow passage. Only
            // explicit overrides need separate collision for other interactions.
            if preview_model.is_none()
                && placement.passable_to_players
                && !model_surfaces
                    .get(&placement.model)
                    .is_some_and(|config| config.solid == Some(SolidMode::PassableToPlayers))
            {
                placement.solid = false;
            }
        }
        let key = Variant {
            animation: placement.animation,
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
    let mut unavailable = BTreeSet::new();
    let mut batches = Batches::default();
    let mut sequences = BTreeMap::new();
    for (model_id, variants) in groups {
        let _: bool = result.model_ids.insert(model_id);
        let config = model_surfaces.get(&model_id).unwrap_or(&default_collision);
        let opacity_scale = config.opacity_scale.unwrap_or(1.);
        ensure!(
            (0. ..=1.).contains(&opacity_scale),
            "Invalid opacity scale for model {model_id}"
        );
        let mut mesh_cache = None;
        let path = format!("{namespace}/models/{model_id}");
        let cache_id = model_id.to_string();
        let preview_by_id = preview_model == Some(cache_id.as_str());
        let preview_prefix = format!("models/garryscape/{path}/");
        let preview_suffix = preview_model
            .filter(|selection| preview_by_id || selection.starts_with(&preview_prefix))
            .map_or_else(String::new, |selection| {
                format!("-preview-{:08x}", crc32fast::hash(selection.as_bytes()))
            });
        let material_root = format!("materials/models/garryscape/{path}");
        let materials = root.join(&material_root);
        let catalog_path = format!("materialsrc/scenery/{model_id}.json");
        let catalog_file = root.join(&catalog_path);
        let mut catalog = read_material_catalog(&catalog_file, &materials)?;
        let mut material_ids: BTreeMap<_, _> = catalog
            .iter()
            .map(|(&id, text)| (text.clone(), id))
            .collect();
        let mut next_material = catalog
            .last_key_value()
            .map_or(0, |(&id, _)| id.saturating_add(1));
        let catalog_size = catalog.len();
        for ((variant, solid), variant_places) in variants {
            let parts: &[Part] = if config.separate_textures.is_some() {
                &[Part::Textures(false), Part::Textures(true)]
            } else if config.surfaceprop.len() == 2
                && config
                    .surfaceprop
                    .get(1)
                    .is_some_and(|prop| prop == "glass")
            {
                &[Part::Glass(false), Part::Glass(true)]
            } else {
                &[Part::Whole]
            };
            for (part_index, &part) in parts.iter().enumerate() {
                let glass = matches!(part, Part::Glass(true));
                let mut instances = Cow::Borrowed(variant_places.as_slice());
                let passable = part_index == 1 && config.passable_secondary;
                if passable {
                    for instance in instances.to_mut() {
                        instance.passable_to_players = true;
                    }
                }
                let collision_enabled = (solid || (passable && !skip_collision))
                    && !(part_index == 1 && config.nonsolid_secondary == Some(true));
                let variant_key = crc32fast::hash(&serde_json::to_vec(&(
                    &variant,
                    collision_enabled,
                    part_index,
                ))?);
                let source =
                    format!("modelsrc/{cache_key}/{model_id}/{variant_key:08x}{preview_suffix}");
                let source_dir = root.join(&source);
                let metadata = source_dir.join("asset.json");
                let batch_geometry = source_dir.join(BATCH_GEOMETRY_FILE);
                if batch_geometry.is_file() {
                    let cached = read_asset(&metadata, &source_dir, &images)?.and_then(|asset| {
                        material_contents(&catalog, &asset).map(|data| (asset, data))
                    });
                    if let Some((asset, vmt_data)) = cached {
                        let geometry = read_batch(
                            &batch_geometry,
                            vmt_data.len(),
                            asset.surface_prop != "none",
                        )?;
                        let remaining =
                            batches.add_geometry(&asset, geometry, &instances, &vmt_data)?;
                        record_labels(&mut result, &asset, &instances);
                        add_asset(&mut result, asset, remaining, &vmt_data, root)?;
                        continue;
                    }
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

                let colored = detail_tints(mesh, &variant, config);
                let (mut triangles, mut bindings, mut colors) = geometry(
                    mesh,
                    &variant,
                    scale,
                    model_id,
                    part,
                    config,
                    &colored,
                    &mesh.vertices,
                );
                if triangles.is_empty() {
                    continue;
                }
                let contacts = if skip_collision {
                    Vec::new()
                } else {
                    triangles
                        .iter()
                        .filter_map(|face| {
                            let id = bindings.get(face.material)?.texture?;
                            Some(Contact {
                                effect: *hazards.get(&id)?,
                                points: face.vertices.map(|vertex| vertex.pos),
                            })
                        })
                        .collect()
                };
                let mut frames = Vec::new();
                let mut looping = false;
                if let Some(id) = variant.animation {
                    let sequence = match sequences.entry(id) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => entry.insert(
                            Sequence::read(cache, id)
                                .with_context(|| format!("Loading scenery animation {id}"))?,
                        ),
                    };
                    let poses;
                    (looping, poses) = sequence.poses(mesh);
                    if poses.iter().any(|pose| &pose.1 != mesh) {
                        for (duration, pose) in poses {
                            let (mut posed_triangles, pose_bindings, pose_colors) = geometry(
                                &pose,
                                &variant,
                                scale,
                                model_id,
                                part,
                                config,
                                &colored,
                                &mesh.vertices,
                            );
                            merge_pose_materials(
                                &mut posed_triangles,
                                pose_bindings,
                                pose_colors,
                                &mut bindings,
                                &mut colors,
                            );
                            frames.push((duration, posed_triangles));
                        }
                    }
                }
                let hidden = !frames.is_empty() && frames.iter().all(|frame| frame.1.is_empty());
                if hidden || frames.iter().all(|frame| frame.1 == triangles) {
                    frames.clear();
                }
                let fallback = common_texture_surface(
                    bindings.iter().filter_map(|binding| binding.texture),
                    texture_surfaces,
                );
                let native_surface = config
                    .surfaceprop
                    .get(part_index)
                    .filter(|prop| prop.as_str() != "default")
                    .or(fallback)
                    .map_or("concrete", String::as_str);
                let mut part_solid = collision_enabled
                    && (native_surface != "water"
                        || passable
                        || matches!(
                            config.solid,
                            Some(SolidMode::Enabled | SolidMode::PassableToPlayers)
                        ));
                let mut surface = if part_solid { native_surface } else { "none" };
                ensure!(
                    !surface.is_empty()
                        && surface
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                    "Invalid scenery surface property {surface:?} for {model_id}"
                );
                let base_variant = !skip_collision
                    && variant.animation.is_none()
                    && variant.scale == [128; 3]
                    && variant.contour.is_none()
                    && !variant.mirror
                    && variant.colors.is_empty()
                    && variant.textures.is_empty();
                let stem = match (base_variant, part_solid) {
                    (true, _) => surface.to_owned(),
                    (false, true) => format!("{surface}_{variant_key:08x}"),
                    (false, false) => format!("{variant_key:08x}"),
                };
                let installed_model = format!("models/garryscape/{path}/{stem}.mdl");
                let preview_selected =
                    preview_by_id || preview_model == Some(installed_model.as_str());
                if hidden && !part_solid && !preview_selected {
                    continue;
                }
                let collision_only = hidden && !preview_selected;
                let mut preview_solid = part_solid && preview_selected;
                let mut asset_materials = Vec::new();
                let mut vmt_data = Vec::new();
                let mut asset_textures = BTreeSet::new();
                fs::create_dir_all(&source_dir)?;
                let mut names = Vec::new();
                if !frames.is_empty() {
                    // Animated DMX keeps its input axes where static DMX receives a quarter turn.
                    let turn = |triangle: &mut Triangle| {
                        for vertex in &mut triangle.vertices {
                            let [x, y, z] = vertex.pos;
                            vertex.pos = [-y, x, z];
                            let [nx, ny, nz] = vertex.normal;
                            vertex.normal = [-ny, nx, nz];
                        }
                    };
                    triangles.iter_mut().for_each(turn);
                    frames
                        .iter_mut()
                        .flat_map(|frame| &mut frame.1)
                        .for_each(turn);
                }
                let cap = config.visual_caps.filter(|_| !glass);
                let back_whole_part = config.two_sided || (glass && !config.native_pane_sides);
                let back_selected_textures = !config.two_sided_textures.is_empty();
                let repair_mesh = !collision_only
                    && (cap.is_some()
                        || back_whole_part
                        || back_selected_textures
                        || config.visual_underside_extension.is_some()
                        || config.visual_underside_width.is_some()
                        || config.visual_seam_width.is_some());
                let filtered_collision = (config.collision_textures.is_some()
                    || !config.disabled_textures.is_empty())
                .then(|| {
                    triangles
                        .iter()
                        .filter(|triangle| {
                            let texture = bindings
                                .get(triangle.material)
                                .and_then(|binding| binding.texture);
                            let included = passable
                                || config.collision_textures.as_ref().is_none_or(|textures| {
                                    texture.is_some_and(|id| textures.contains(&id))
                                });
                            included
                                && !texture.is_some_and(|id| config.disabled_textures.contains(&id))
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                });
                if !config.disabled_textures.is_empty()
                    && filtered_collision.as_ref().is_some_and(Vec::is_empty)
                {
                    part_solid = false;
                    surface = "none";
                    preview_solid = false;
                }
                let collision_geometry = filtered_collision
                    .filter(|faces| !faces.is_empty())
                    .or_else(|| (collision_only || repair_mesh).then(|| triangles.clone()));
                if repair_mesh {
                    let palette = |material: usize| {
                        bindings
                            .get(material)
                            .is_some_and(|binding| binding.texture.is_none())
                    };
                    for render_mesh in
                        once(&mut triangles).chain(frames.iter_mut().map(|frame| &mut frame.1))
                    {
                        let native_count = render_mesh.len();
                        if let Some(length) = config.visual_underside_extension {
                            scenery_caps::extend_base(render_mesh, scale * 0.5, length);
                        }
                        if let Some(mode) = cap.filter(|mode| *mode != VisualCaps::ThinSheet) {
                            scenery_caps::close(
                                render_mesh,
                                mode,
                                palette,
                                config.patch_limits.as_ref(),
                                scale * 0.5,
                            );
                        }
                        if !glass {
                            if config.visual_seam_width.is_some()
                                || config.visual_underside_width.is_some()
                            {
                                let unit = scale * 0.5;
                                scenery_caps::stitch(
                                    render_mesh,
                                    config.visual_seam_width.unwrap_or_default() * unit,
                                    config.visual_base_seam_height.unwrap_or_default() * unit,
                                    config.visual_underside_width.unwrap_or_default() * unit,
                                    palette,
                                );
                            }
                            if cap == Some(VisualCaps::ThinSheet) {
                                scenery_caps::close(
                                    render_mesh,
                                    VisualCaps::ThinSheet,
                                    palette,
                                    None,
                                    1.,
                                );
                            }
                        }
                        if back_whole_part || back_selected_textures {
                            scenery_caps::back_selected(render_mesh, native_count, |material| {
                                back_whole_part
                                    || bindings
                                        .get(material)
                                        .is_some_and(|binding| binding.backface)
                            });
                        }
                    }
                }
                if collision_only {
                    // Keep the bind geometry for clipping when every cache pose is invisible.
                    triangles.clear();
                }
                let (render_bindings, render_colors) =
                    used_render_materials(&mut triangles, &mut frames, bindings, colors);
                for (binding, face_colors) in render_bindings.into_iter().zip(render_colors) {
                    let texture = binding.texture;
                    let luminous = matches!(
                        (model_id, texture),
                        (2255 | 3453 | 35878 | 38150, Some(110)) | (36492, Some(111))
                    );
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
                    if result.textures.insert(texture_name.clone()) {
                        if let Some(texture_id) = available {
                            let id = i32::from(texture_id);
                            let image = native
                                .image(id)
                                .context("Missing generated scenery texture")?;
                            let _: u32 = texture_writer.write(
                                id,
                                &texture_name,
                                Some(image),
                                shared,
                                &images,
                            )?;
                        } else if uses_palette {
                            texture_writer.write_palette(shared, &images)?;
                        } else {
                            let _: u32 =
                                texture_writer.write(-1_i32, "_white", None, shared, &images)?;
                        }
                    }
                    let image = available.and_then(|id| native.image(i32::from(id)));
                    let alpha = available.is_some_and(|id| !native.is_opaque(id))
                        && image.is_some_and(|rendered| {
                            rendered.pixels.iter().any(|pixel| pixel[3] < 255)
                        });
                    let opacity = f32::from(255_u8.saturating_sub(binding.transparency)) / 255.
                        * opacity_scale
                        * if glass {
                            config
                                .glass_alpha
                                .map_or(1., |opacity_byte| f32::from(opacity_byte) / 255.)
                        } else {
                            1.
                        };
                    let is_sunray = matches!(model_id, 36742 | 36743);
                    let effects = if glass { "\"$nodecal\" \"0\"\n" } else { "" };
                    let cutout = if hidden {
                        // Single-model preview still needs a Source reference mesh for its bounds.
                        "\"$translucent\" \"1\"\n\"$alpha\" \"0\"\n".to_owned()
                    } else if model_id == 11549 {
                        format!("\"$additive\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
                    } else if luminous {
                        format!("\"$translucent\" \"1\"\n\"$additive\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
                    } else if binding.transparency != 0 || config.opacity_scale.is_some() {
                        format!("\"$translucent\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
                    } else if alpha
                        && !texture.is_some_and(|id| config.opaque_textures.contains(&id))
                    {
                        "\"$alphatest\" \"1\"\n\"$alphatestreference\" \"0.01\"\n".to_owned()
                    } else {
                        String::new()
                    };
                    let color = texture.map_or_else(String::new, |id| {
                        let samples = if model_id == 1699 || config.tint_textures.contains(&id) {
                            binding
                                .color
                                .as_ref()
                                .map_or(face_colors.as_slice(), from_ref)
                        } else {
                            face_colors.as_slice()
                        };
                        model_tint(samples, image.map(Rc::as_ref))
                    });
                    let shader = if model_id == 11549 || model_id == 24521 || luminous || is_sunray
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
                    let material_id = match material_ids.entry(material.clone()) {
                        Entry::Occupied(entry) => *entry.get(),
                        Entry::Vacant(entry) => {
                            let identifier = next_material;
                            next_material = next_material.saturating_add(1);
                            let _prior = catalog.insert(identifier, material.clone());
                            let _binding = entry.insert(identifier);
                            identifier
                        }
                    };
                    let name = material_id.to_string();
                    asset_materials.push(format!("{material_root}/{name}.vmt"));
                    vmt_data.push(material);
                    names.push(name);
                }
                let unit = scale * 0.5 / 128.;
                let [east, height, north] = variant.scale.map(|value| unit * f32::from(value));
                let point = |[x, y, z]: [f32; 3]| {
                    let northing = if variant.mirror {
                        -y * north
                    } else {
                        y * north
                    };
                    if frames.is_empty() {
                        [x * east, northing, z * height]
                    } else {
                        [-northing, x * east, z * height]
                    }
                };
                let authored = if part_index == 0 {
                    &config.collision_prisms
                } else {
                    &config.secondary_collision_prisms
                };
                let mut prisms: Vec<_> = authored
                    .iter()
                    .map(|sections| {
                        dmx::Prism(sections.map(|[z, lo_x, hi_x, lo_y, hi_y]| {
                            [[lo_x, lo_y], [hi_x, lo_y], [hi_x, hi_y], [lo_x, hi_y]]
                                .map(|[x, y]| point([x, y, z]))
                        }))
                    })
                    .collect();
                if part_index == 0 {
                    prisms.extend(
                        config
                            .collision_wedges
                            .iter()
                            .map(|wedge| dmx::Prism(wedge.map(|section| section.map(point)))),
                    );
                }
                if variant.mirror {
                    for prism in &mut prisms {
                        for section in &mut prism.0 {
                            section.reverse();
                        }
                    }
                }
                let collision = part_solid.then(|| dmx::SceneryCollision {
                    triangles: collision_geometry.unwrap_or_else(|| triangles.clone()),
                    complexity: if glass
                        && pane_depth(
                            triangles
                                .iter()
                                .flat_map(|face| face.vertices.map(|vertex| vertex.pos)),
                        )
                        .2 >= 1.
                    {
                        CollisionComplexity::Auto
                    } else if part_index == 1 {
                        config.secondary_complexity.unwrap_or(config.complexity)
                    } else {
                        config.complexity
                    },
                    max_pieces: config.max_pieces,
                    profile: config.profile.map(|profile| (profile, variant.mirror)),
                    prisms,
                });
                let animation = variant.animation.filter(|_| !frames.is_empty());
                let batch_nonsolid = animation.is_none()
                    && (!skip_collision || !glass || config.glass_alpha.is_none());
                let batch_only = !preview_selected
                    && if part_solid {
                        can_batch_solid(animation, &vmt_data)
                    } else {
                        batch_nonsolid
                    };
                if !batch_only {
                    dmx::write_scenery(
                        &triangles,
                        &names,
                        &source_dir,
                        &path,
                        &stem,
                        if preview_solid { surface } else { "default" },
                        collision.as_ref().filter(|_| preview_solid),
                        (!frames.is_empty()).then_some(dmx::AnimatedScenery {
                            frames: &frames,
                            looping,
                            materials: &vmt_data,
                            exact_poses: config.exact_poses == Some(true),
                        }),
                        max_triangles,
                    )
                    .with_context(|| {
                        format!("Exporting scenery model {model_id}, animation {animation:?}")
                    })?;
                }
                let asset = Asset {
                    contacts,
                    model: installed_model,
                    surface_prop: surface.to_owned(),
                    solid: preview_solid,
                    batch_only,
                    source,
                    animation,
                    materials: asset_materials,
                    material_catalog: (!collision_only).then(|| catalog_path.clone()),
                    textures: asset_textures,
                };
                let remaining = if collision.is_some() || batch_nonsolid {
                    let geometry = BatchGeometry {
                        triangles,
                        collision,
                    };
                    write_batch(&batch_geometry, &geometry)?;
                    batches.add_geometry(&asset, geometry, &instances, &vmt_data)?
                } else {
                    instances.iter().collect()
                };
                super::publish_texture_file(&metadata, &serde_json::to_vec(&asset)?)?;
                record_labels(&mut result, &asset, &instances);
                add_asset(&mut result, asset, remaining, &vmt_data, root)?;
            }
        }
        if catalog.len() != catalog_size || (!catalog.is_empty() && !catalog_file.is_file()) {
            let directory = catalog_file
                .parent()
                .context("Missing scenery material directory")?;
            fs::create_dir_all(directory)?;
            super::publish_texture_file(&catalog_file, &serde_json::to_vec(&catalog)?)?;
        }
    }
    let path = format!("{namespace}/regions/{region_id}");
    for (index, partition) in batches
        .nonsolid
        .render_partitions(max_triangles)
        .into_iter()
        .enumerate()
    {
        add_batch(
            &mut result,
            partition,
            &path,
            &format!("nonsolid_{index}"),
            &format!("modelsrc/regions/{region_id}/source/nonsolid_{index}"),
            "none",
            false,
            batches.nonsolid_textures.clone(),
            root,
            max_triangles,
        )?;
    }
    for (group, partitions) in batches.solid {
        let [east, north] = group.cell;
        let kind = if group.passable { "passable" } else { "solid" };
        let surface = &group.surface;
        for (index, partition) in partitions.into_iter().enumerate() {
            let stem = format!("{kind}_{surface}_{east}_{north}_{index}");
            let textures = partition.textures().clone();
            add_batch(
                &mut result,
                partition,
                &path,
                &stem,
                &format!("modelsrc/regions/{region_id}/source/{stem}"),
                surface,
                group.passable,
                textures,
                root,
                max_triangles,
            )?;
        }
    }
    result.model_labels = mem::take(&mut result.label_surfaces)
        .into_iter()
        .map(|((id, point), surfaces)| (id, point.map(f32::from_bits), surfaces))
        .collect();
    Ok(result)
}

/// Track original model IDs even when the placements share one compiled model.
fn record_labels(result: &mut Export, asset: &Asset, instances: &[Placement]) {
    for place in instances {
        if !asset.contacts.is_empty() {
            let transform = PlacementTransform::new(place);
            result
                .contacts
                .extend(asset.contacts.iter().map(|face| Contact {
                    effect: face.effect,
                    points: face.points.map(|point| transform.position(point)),
                }));
        }
        let key = (place.model, place.position.map(f32::to_bits));
        let _added = result
            .label_surfaces
            .entry(key)
            .or_default()
            .insert(asset.surface_prop.clone());
    }
}

/// Publish one static regional model and its origin-relative spawn.
#[allow(
    clippy::too_many_arguments,
    reason = "asset paths and physics behavior are explicit"
)]
fn add_batch(
    result: &mut Export,
    partition: Batch,
    path: &str,
    stem: &str,
    source: &str,
    surface: &str,
    passable: bool,
    textures: BTreeSet<String>,
    root: &Path,
    cap: NonZeroUsize,
) -> Result<()> {
    let collision_only = partition.collision_only();
    if let Some((materials, solid)) =
        partition.write(&root.join(source), root, path, stem, surface, cap)?
    {
        let model = format!("models/garryscape/{path}/{stem}.mdl");
        result.placements.push(Instance {
            model: model.clone(),
            position: [0.; 3],
            yaw: 0,
            slope: [0.; 2],
            solid,
            collision_only,
            passable_to_players: passable,
        });
        result.materials.extend(materials.iter().cloned());
        result.textures.extend(textures.iter().cloned());
        result.models.push(Asset {
            contacts: Vec::new(),
            model,
            surface_prop: surface.to_owned(),
            solid,
            batch_only: false,
            source: source.to_owned(),
            animation: None,
            materials,
            material_catalog: None,
            textures,
        });
    }
    Ok(())
}

/// Check references before reusing an already exported scenery variant.
fn read_asset(metadata: &Path, source: &Path, images: &Path) -> Result<Option<Asset>> {
    let Ok(data) = fs::read(metadata) else {
        return Ok(None);
    };
    let asset: Asset = serde_json::from_slice(&data)?;
    if !asset
        .textures
        .iter()
        .all(|name| images.join(format!("{name}.vtf")).is_file())
        || (asset.solid && !source.join("collision.dmx").is_file())
    {
        return Ok(None);
    }
    if asset.batch_only {
        return Ok(Some(asset));
    }
    let Ok(qc) = fs::read_to_string(source.join("model.qc")) else {
        return Ok(None);
    };
    for line in qc.lines().filter(|line| {
        line.starts_with("$body ") || line.starts_with("$sequence ") || line.starts_with("studio ")
    }) {
        let name = line.split('"').nth(1).context("Invalid shared model QC")?;
        if !source.join(name).is_file() {
            return Ok(None);
        }
    }
    Ok(Some(asset))
}

/// Add one shared model and its region-specific spawn positions to the manifest.
fn add_asset(
    export: &mut Export,
    asset: Asset,
    instances: Vec<&Placement>,
    definitions: &[String],
    root: &Path,
) -> Result<()> {
    if !instances.is_empty() {
        for (relative, definition) in asset.materials.iter().zip(definitions) {
            let path = root.join(relative);
            if fs::read_to_string(&path).as_deref().ok() != Some(definition) {
                let directory = path.parent().context("Missing model material directory")?;
                fs::create_dir_all(directory)?;
                super::publish_texture_file(&path, definition.as_bytes())?;
            }
        }
        export.materials.extend(asset.materials.iter().cloned());
        export.textures.extend(asset.textures.iter().cloned());
    }
    for instance in instances {
        export.placements.push(Instance {
            model: asset.model.clone(),
            position: instance.position,
            yaw: instance.yaw,
            slope: instance.slope,
            solid: false,
            collision_only: false,
            passable_to_players: false,
        });
    }
    export.models.push(asset);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{common_texture_surface, detail_tints, ModelCollision, Variant};
    use crate::model::{Face, Mesh};
    use std::collections::BTreeMap;

    #[test]
    fn keeps_distinct_colors_on_remapped_textures() {
        let variant = Variant {
            animation: None,
            scale: [128; 3],
            contour: None,
            mirror: false,
            colors: BTreeMap::new(),
            textures: BTreeMap::from([(144, 216)]),
        };
        let mesh = Mesh {
            vertices: Vec::new(),
            vertex_groups: Vec::new(),
            faces: [(144, 5904), (144, 9114), (63, 5400), (63, 5404)]
                .into_iter()
                .map(|(texture, color)| Face {
                    indices: [0; 3],
                    color,
                    skin: None,
                    transparency: 0,
                    texture: Some(texture),
                    mapping: None,
                    uv: None,
                })
                .collect(),
        };
        assert!(detail_tints(&mesh, &variant, &ModelCollision::default())
            .into_iter()
            .eq([216]));
    }

    #[test]
    fn only_inherits_a_surface_shared_by_all_textures() {
        let surfaces = BTreeMap::from([
            (123_i32, String::from("sand")),
            (128_i32, String::from("sand")),
            (595_i32, String::from("wood")),
        ]);
        assert_eq!(
            common_texture_surface([123, 128].into_iter(), &surfaces).map(String::as_str),
            Some("sand")
        );
        for ids in [vec![123, 595], vec![123, 999], Vec::new()] {
            assert!(common_texture_surface(ids.into_iter(), &surfaces).is_none());
        }
    }
}
