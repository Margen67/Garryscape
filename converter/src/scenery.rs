// SPDX-License-Identifier: AGPL-3.0-or-later
//! Revision 530 scenery definitions and landscape placements.
#![allow(
    clippy::default_numeric_fallback,
    reason = "native opcode and tile constants infer their integer types"
)]
use crate::{
    binary::Reader,
    cache::{self, Cache},
    terrain::{self, World},
    xtea,
};
use anyhow::{bail, ensure, Context as _, Result};
use core::num::NonZeroUsize;
use serde::{de::Error as _, Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Shape used to generate baked scenery collision.
#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CollisionComplexity {
    /// Choose a box or single convex hull from the model geometry.
    #[default]
    Auto,
    /// Fit one convex hull around the native surface vertices.
    Hull,
    /// Fit sloping convex wedges to the treads around an open center.
    Spiral,
    /// Use an axis-aligned box in model space.
    Box,
    /// Use solid slabs for merged walkable treads.
    Treads,
    /// Use only level tread faces and omit narrow trim.
    LevelTreads,
    /// Fit a few convex prisms to the outline of a wall or support.
    Profile,
    /// Use a thin solid slab for each model face.
    Panels,
    /// Merge neighboring faces into convex slabs.
    Shell,
}

/// Longitudinal direction for a coarse collision profile in model space.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ProfileAxis {
    /// Eastward along local X.
    #[default]
    East,
    /// Northward along local Y.
    North,
    /// Upward along local Z, for objects that taper with height.
    Vertical,
    /// Along the positive X/Y diagonal.
    Diagonal,
    /// Along the positive X / negative Y diagonal.
    ReverseDiagonal,
}

/// Dimensions and subdivisions of a coarse collision profile.
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CollisionProfile {
    /// Direction in which to subdivide the input mesh.
    #[serde(default)]
    pub axis: ProfileAxis,
    /// Longitudinal subdivisions.
    pub sections: NonZeroUsize,
    /// Separate the near facade from supports behind it.
    #[serde(default)]
    pub split_facade: bool,
    /// Optional explicit cut for a two-section profile.
    pub first_cut: Option<f32>,
    /// Fit a level upper plane to each separate section.
    #[serde(default)]
    pub flat_top: bool,
    /// Fit one smooth slope through the visible treads.
    #[serde(default)]
    pub ramp: bool,
    /// Corner bevel in Source units.
    pub bevel: Option<f32>,
}

/// Which horizontal openings can be sealed for a scenery model.
#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum VisualCaps {
    /// Fill open undersides at any elevation.
    Bottom,
    /// Keep the model's grounded underside open.
    Raised,
    /// Fill underside seams in the upper half of the model.
    Upper,
    /// Fill upward-facing openings in the upper half of the model.
    Top,
    /// Preserve the grounded underside.
    AboveBase,
    /// Preserve vertical side seams.
    Nonvertical,
    /// Back a thin sheet along its original surface, leaving its perimeter open.
    ThinSheet,
    /// Preserve vertical seams and the grounded underside.
    NonverticalAboveBase,
    /// Fill only closed horizontal underside loops.
    ClosedBottom,
    /// Keep the two lowest horizontal undersides open.
    RaisedTwo,
    /// Close planar seams in any orientation.
    All,
}

/// Explicit player clipping mode for a cache model.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SolidMode {
    /// Force collision regardless of native clipping.
    Enabled,
    /// Suppress all collision.
    Disabled,
    /// Keep physics collision while allowing players through.
    PassableToPlayers,
}

/// Reject the old boolean opt-in and report the supported choices.
fn deserialize_solid<'de, D>(deserializer: D) -> Result<Option<SolidMode>, D::Error>
where
    D: Deserializer<'de>,
{
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Bool(true) => Ok(Some(SolidMode::Enabled)),
        serde_json::Value::Bool(false) => Ok(Some(SolidMode::Disabled)),
        serde_json::Value::String(mode) if mode == "passableToPlayers" => {
            Ok(Some(SolidMode::PassableToPlayers))
        }
        serde_json::Value::Null
        | serde_json::Value::String(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_) => Err(D::Error::custom(
            "solid must be a boolean or \"passableToPlayers\"",
        )),
    }
}

/// Optional collision and surface overrides for one cache model.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent options from the shared rules"
)]
pub(crate) struct ModelCollision {
    /// Numeric constraints on geometric patches in native model units.
    pub patch_limits: Option<BTreeMap<String, f32>>,
    /// Length of the bottom return on recessed railing bases.
    pub visual_underside_extension: Option<f32>,
    /// Textures excluded from collision by the shared rules.
    #[serde(default)]
    pub disabled_textures: Vec<u16>,
    /// Secondary faces permit player movement but block props.
    #[serde(default)]
    pub passable_secondary: bool,
    /// Surface properties for the model and optional second material group.
    #[serde(default)]
    pub surfaceprop: Vec<String>,
    /// Override the cache location clipping mode.
    #[serde(default, deserialize_with = "deserialize_solid")]
    pub solid: Option<SolidMode>,
    /// Omit this asset from the installed scene.
    pub skip: Option<bool>,
    /// Lowest and highest usable ladder rung in native height units.
    pub ladder: Option<[f32; 2]>,
    /// Override the automatic collision shape.
    #[serde(default)]
    pub complexity: CollisionComplexity,
    /// Override the maximum number of convex pieces in a compound model.
    pub max_pieces: Option<usize>,
    /// Optional coarse hull profile for walls and supports.
    pub profile: Option<CollisionProfile>,
    /// Apply cache terrain contours to scenery that needs baked vertex heights.
    #[serde(default)]
    pub ground_contour: bool,
    /// Restrict collision to faces using one of these native textures.
    pub collision_textures: Option<Vec<u16>>,
    /// Dedicated hulls defined by lower and upper reference sections in native units.
    #[serde(default)]
    pub collision_prisms: Vec<[[f32; 5]; 2]>,
    /// Compound collision for the second material group.
    #[serde(default)]
    pub secondary_collision_prisms: Vec<[[f32; 5]; 2]>,
    /// Nonhorizontal convex prisms given in native east, north and height coordinates.
    #[serde(default)]
    pub collision_wedges: Vec<[[[f32; 3]; 4]; 2]>,
    /// Suppress the second material group's physics mesh.
    pub nonsolid_secondary: Option<bool>,
    /// Smooth shared normals on these deforming or curved native surfaces.
    #[serde(default)]
    pub smooth_textures: Vec<u16>,
    /// Textures that select the second collision surface on a mixed-material model.
    pub separate_textures: Option<Vec<u16>>,
    /// Native face colors carry the picture on these texture bindings.
    #[serde(default)]
    pub flat_color_textures: Vec<u16>,
    /// Preserve distinct per-face modulations on these textured surfaces.
    #[serde(default)]
    pub tint_textures: Vec<u16>,
    /// Preserve both sides of an authored decorative sheet.
    #[serde(default)]
    pub two_sided: bool,
    /// Render both sides of faces using these native textures.
    #[serde(default)]
    pub two_sided_textures: Vec<u16>,
    /// Optional opacity multiplier for the model’s separate glass pane.
    pub glass_alpha: Option<u8>,
    /// Multiply native face opacity for translucent models with overlapping layers.
    pub opacity_scale: Option<f32>,
    /// Raise flat ground overlays in Source units.
    pub ground_lift: Option<f32>,
    /// Keep these textures opaque even in animated variants.
    #[serde(default)]
    pub opaque_textures: Vec<u16>,
    /// Keep independently textured exterior and interior faces on a thin pane.
    #[serde(default)]
    pub native_pane_sides: bool,
    /// Override the collision shape of the secondary material group.
    pub secondary_complexity: Option<CollisionComplexity>,
    /// Export the exact native geometry for each changing pose.
    pub exact_poses: Option<bool>,
    /// Level boundaries of the visible mesh to close.
    pub visual_caps: Option<VisualCaps>,
    /// Maximum width of narrow visual seams to stitch, in cache model units.
    pub visual_seam_width: Option<f32>,
    /// Allow taller vertical seam strips where an edge meets the base.
    pub visual_base_seam_height: Option<f32>,
    /// Maximum width of a downward-facing return or open base corner to close.
    pub visual_underside_width: Option<f32>,
}

impl ModelCollision {
    /// Use explicit surface properties first, then fall back to native clipping.
    fn solid_for(&self, cache_solid: bool) -> bool {
        matches!(
            self.solid,
            Some(SolidMode::Enabled | SolidMode::PassableToPlayers)
        ) || self.solid != Some(SolidMode::Disabled)
            && !self.surfaceprop.iter().any(|prop| prop == "water")
            && (cache_solid
                || self.ladder.is_some()
                || self.surfaceprop.iter().any(|prop| prop != "default"))
    }
}

/// Read the shared model collision configuration.
pub(crate) fn model_collision() -> Result<BTreeMap<u16, ModelCollision>> {
    Ok(serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/models.json"
    )))?)
}

// Reference: RT4 LocType and 2009Scape LandscapeParser.
#[derive(Clone)]
/// One model instance derived from a landscape object.
pub(crate) struct Placement {
    /// Model archive identifier.
    pub model: u16,
    /// Default native location sequence when one is defined.
    pub animation: Option<u16>,
    /// Placement origin in compiled Source coordinates.
    pub position: [f32; 3],
    /// Source yaw in degrees.
    pub yaw: i32,
    /// Pitch and roll for terrain-aligned ground decor.
    pub slope: [f32; 2],
    /// Tile corner height offsets and heading for baked bridge contours.
    pub contour: Option<([i32; 4], i32)>,
    /// Whether this instance blocks movement in the game.
    pub solid: bool,
    /// Whether players pass through this instance.
    pub passable_to_players: bool,
    /// Usable ladder endpoints relative to the placed model origin.
    pub ladder: Option<[f32; 2]>,
    /// Per-axis native scaling factors, where 128 is unchanged.
    pub scale: [u16; 3],
    /// Whether the model is mirrored.
    pub mirror: bool,
    /// Native face color replacements.
    pub colors: BTreeMap<u16, u16>,
    /// Native face texture replacements.
    pub textures: BTreeMap<u16, u16>,
}

/// Static model and clipping parameters for a cache location.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent native location flags"
)]
struct Definition {
    /// Whether the named location is a door, absent for unnamed locations.
    door: Option<bool>,
    /// Cache sequence used while the location is idle.
    animation: Option<u16>,
    /// Model archive indices and placement shapes.
    models: Vec<(u16, u8)>,
    /// Footprint width and length in cache tiles.
    size: [i32; 2],
    /// Movement clipping mode.
    clip: u8,
    /// How far shape-five decorations project inward from this wall.
    wall_displacement: u8,
    /// Whether ground decoration follows the terrain.
    align_ground: bool,
    /// Whether clipping is disabled independently of shape.
    force_no_clip: bool,
    /// Whether the model is mirrored.
    mirror: bool,
    /// Per-axis native scaling factors, where 128 is unchanged.
    scale: [u16; 3],
    /// Local translation in native model units.
    offset: [i32; 3],
    /// The optional morph alternatives, followed by the fallback.
    children: Vec<u16>,
    /// Native face color replacements.
    colors: BTreeMap<u16, u16>,
    /// Native face texture replacements.
    textures: BTreeMap<u16, u16>,
    /// Loop, range in tiles, and randomly triggered scenery sounds.
    ambient: Ambient,
}

/// Native scenery sound definition attached to a location.
#[derive(Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Ambient {
    /// Continuous sound in cache archive 4.
    loop_sound: Option<u16>,
    /// Audible distance beyond the object's tile footprint.
    range: u8,
    /// Minimum and maximum delay in client ticks for one-shot sounds.
    delay: [u16; 2],
    /// Alternate one-shot sounds.
    clips: Vec<u16>,
}

/// Audible area of a placed cache location.
#[derive(serde::Serialize)]
pub(crate) struct AmbientSource {
    /// Source coordinates of the center of the location's tile footprint.
    position: [f32; 3],
    /// Half-size of that footprint in Source units.
    half: [f32; 2],
    /// Original location sound parameters.
    #[serde(flatten)]
    ambient: Ambient,
}

/// Scenery geometry and sound locations decoded together from the landscape.
pub(crate) struct Scene {
    /// Render and collision input instances.
    pub placements: Vec<Placement>,
    /// Each sound source occurs once per location, regardless of model count.
    pub ambience: Vec<AmbientSource>,
}

impl Default for Definition {
    fn default() -> Self {
        Self {
            door: None,
            animation: None,
            models: Vec::new(),
            size: [1; 2],
            clip: 2,
            wall_displacement: 16,
            align_ground: false,
            force_no_clip: false,
            mirror: false,
            scale: [128; 3],
            offset: [0; 3],
            children: Vec::new(),
            colors: BTreeMap::new(),
            textures: BTreeMap::new(),
            ambient: Ambient::default(),
        }
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::min_ident_chars,
    clippy::too_many_lines,
    reason = "decode bounded opcode fields and integer cache values"
)]
/// Decode one location definition in cache opcode order.
fn definition(data: &[u8]) -> Result<Definition> {
    let mut result = Definition::default();
    let mut reader = Reader::new(data);
    loop {
        let code = reader.u8()?;
        match code {
            0 => break,
            1 | 5 => {
                let count = reader.u8()?;
                let mut models = Vec::new();
                for _ in 0..count {
                    let model = reader.u16()?;
                    let shape = if code == 1 { reader.u8()? } else { 10 };
                    models.push((model, shape));
                }
                if result.models.is_empty() {
                    result.models = models;
                }
            }
            2 => {
                let name = reader.string_bytes()?;
                if !name.is_empty() && !name.eq_ignore_ascii_case(b"null") {
                    result.door =
                        Some(name.split(|byte| !byte.is_ascii_alphabetic()).any(|word| {
                            word.eq_ignore_ascii_case(b"door")
                                || word.eq_ignore_ascii_case(b"doors")
                        }));
                }
            }
            30..=34 => reader.skip_string()?,
            14 | 15 => result.size[usize::from(code - 14)] = i32::from(reader.u8()?),
            17 => result.clip = 0,
            27 => result.clip = 1,
            21 => result.align_ground = true,
            18 | 22 | 23 | 64 | 73 | 82 | 88..=91 | 94..=97 => {}
            28 => result.wall_displacement = reader.u8()?,
            19 | 29 | 39 | 69 | 75 | 81 | 101 => {
                let _: u8 = reader.u8()?;
            }
            24 => {
                let sequence = reader.u16()?;
                result.animation = (sequence != u16::MAX).then_some(sequence);
            }
            60 | 68 | 93 | 102 => {
                let _: u16 = reader.u16()?;
            }
            40 | 41 => {
                let table = if code == 40 {
                    &mut result.colors
                } else {
                    &mut result.textures
                };
                for _ in 0..reader.u8()? {
                    let _: Option<u16> = table.insert(reader.u16()?, reader.u16()?);
                }
            }
            42 => {
                let count = usize::from(reader.u8()?);
                let _: &[u8] = reader.take(count)?;
            }
            62 => result.mirror = true,
            65..=67 => result.scale[usize::from(code - 65)] = reader.u16()?,
            70..=72 => {
                result.offset[usize::from(code - 70)] = i32::from(reader.u16()?.cast_signed());
            }
            74 => result.force_no_clip = true,
            77 | 92 => {
                let _: &[u8] = reader.take(4)?;
                let fallback = if code == 92 { reader.u16()? } else { u16::MAX };
                for _ in 0..=reader.u8()? {
                    result.children.push(reader.u16()?);
                }
                result.children.push(fallback);
            }
            78 => {
                let id = reader.u16()?;
                result.ambient.loop_sound = (id != u16::MAX).then_some(id);
                result.ambient.range = reader.u8()?;
            }
            100 => {
                let _: &[u8] = reader.take(3)?;
            }
            79 => {
                result.ambient.delay = [reader.u16()?, reader.u16()?];
                result.ambient.range = reader.u8()?;
                for _ in 0..reader.u8()? {
                    let id = reader.u16()?;
                    if id != u16::MAX {
                        result.ambient.clips.push(id);
                    }
                }
            }
            249 => {
                for _ in 0..reader.u8()? {
                    let string = reader.u8()? == 1;
                    let _: u32 = reader.u24()?;
                    if string {
                        reader.skip_string()?;
                    } else {
                        let _: u32 = reader.u32()?;
                    }
                }
            }
            _ => bail!(
                "Unknown scenery definition opcode {code} at {}",
                reader.position
            ),
        }
    }
    reader.finish()?;
    Ok(result)
}

/// Read a definition or resolve its default morph, with a cycle bound.
fn load_definition(cache: &mut Cache, mut id: u32) -> Result<Definition> {
    for _ in 0..16 {
        let data = cache.file(16, id >> 8, id & 255)?;
        let def = definition(&data).with_context(|| format!("Scenery definition {id}"))?;
        if !def.models.is_empty() || def.children.is_empty() {
            return Ok(def);
        }
        let child = def
            .children
            .first()
            .copied()
            .filter(|&child| child != u16::MAX)
            .or_else(|| {
                def.children
                    .last()
                    .copied()
                    .filter(|&child| child != u16::MAX)
            });
        let Some(child_id) = child else {
            return Ok(def);
        };
        id = u32::from(child_id);
    }
    bail!("Scenery morph recursion exceeded for {id}")
}

/// One object ID and its native placement records.
pub(crate) struct Locations {
    /// Object definition in cache index 16.
    id: u32,
    /// Packed tile position and shape/rotation byte per placement.
    tiles: Vec<(usize, u8)>,
}

/// Parse and validate the native landscape stream before trusting decompressed data.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "native positive tile deltas include a one-based offset"
)]
fn locations(data: &[u8]) -> Result<Vec<Locations>> {
    let mut reader = Reader::new(data);
    let mut id = -1_i32;
    let mut result = Vec::new();
    loop {
        let mut delta = 0_i32;
        loop {
            let step = i32::from(reader.smart()?);
            delta = delta
                .checked_add(step)
                .context("Scenery ID delta overflow")?;
            if step != 32767 {
                break;
            }
        }
        if delta == 0 {
            break;
        }
        id = id.checked_add(delta).context("Scenery ID overflow")?;
        let mut tile = 0_usize;
        let mut tiles = Vec::new();
        loop {
            let step = usize::from(reader.smart()?);
            if step == 0 {
                break;
            }
            tile = tile
                .checked_add(step - 1)
                .context("Landscape tile overflow")?;
            let code = reader.u8()?;
            ensure!(tile >> 12 < 4, "Invalid landscape plane");
            tiles.push((tile, code));
        }
        result.push(Locations {
            id: u32::try_from(id)?,
            tiles,
        });
    }
    reader.finish()?;
    Ok(result)
}

/// Read a landscape group, loading its XTEA key only if plaintext decoding fails.
#[allow(
    clippy::min_ident_chars,
    reason = "region coordinates use their cache name convention"
)]
pub(crate) fn read_landscape(
    cache: &mut Cache,
    root: &Path,
    keys: Option<&Path>,
    x: u8,
    y: u8,
) -> Result<Vec<Locations>> {
    let name = format!("l{x}_{y}");
    let Some(group) = terrain::named_group(cache, &name)? else {
        return Ok(Vec::new());
    };
    let context = || format!("Region {x}_{y} landscape {name} (5/{group})");
    let (mut raw, definition) = cache.checked_group(5, group).with_context(context)?;
    ensure!(
        definition.files.len() == 1,
        "{}: expected one landscape file",
        context()
    );
    if let Ok((data, _)) = cache::decode(&raw) {
        let plain = locations(&data);
        if raw.first() != Some(&0) || plain.is_ok() {
            return plain.with_context(context);
        }
    }
    let region = (u16::from(x) << 8) | u16::from(y);
    let (key, path) = xtea::find(root, keys, region).with_context(context)?;
    xtea::decrypt(raw.get_mut(5..).context("Truncated landscape header")?, key);
    let decode = || locations(&cache::decode(&raw)?.0);
    decode().with_context(|| {
        format!(
            "{}: XTEA key in {} could not decode the archive. Check that the keys match this cache",
            context(),
            path.display()
        )
    })
}

/// Expand each landscape location into its model instances.
#[allow(
    clippy::too_many_lines,
    reason = "apply native positioning, orientation and clipping together"
)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::min_ident_chars,
    clippy::similar_names,
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    reason = "native tile positions and rotation conventions from the cache"
)]
pub(crate) fn load(
    cache: &mut Cache,
    world: &World,
    scale: f32,
    map: Vec<Locations>,
    collision: &BTreeMap<u16, ModelCollision>,
) -> Result<Scene> {
    let mut result = Vec::new();
    let mut ambience = Vec::new();
    let definitions = map
        .iter()
        .map(|location| load_definition(cache, location.id))
        .collect::<Result<Vec<_>>>()?;
    let door_models: BTreeSet<_> = definitions
        .iter()
        .filter(|definition| definition.door == Some(true))
        .flat_map(|definition| definition.models.iter().map(|entry| entry.0))
        .collect();
    let mut wall_displacements = BTreeMap::new();
    for (location, def) in map.iter().zip(&definitions) {
        for &(tile, code) in &location.tiles {
            if code >> 2 <= 3 {
                let _: Option<u8> = wall_displacements.insert(tile, def.wall_displacement);
            }
        }
    }
    for (location, def) in map.into_iter().zip(definitions) {
        for (tile, code) in location.tiles {
            let plane = tile >> 12;
            let x = i32::try_from((tile >> 6) & 63)?;
            let y = i32::try_from(tile & 63)?;
            let shape = code >> 2;
            let rotation = i32::from(code & 3);
            let lookup = match shape {
                5..=8 => 4,
                11 => 10,
                _ => shape,
            };
            let [width, length] = if rotation & 1 == 0 {
                def.size
            } else {
                [def.size[1], def.size[0]]
            };
            let [low_x, high_x] = [x + width / 2, x + (width + 1) / 2];
            let [low_y, high_y] = [y + length / 2, y + (length + 1) / 2];
            let ground = -[
                world.tile(plane, low_x, low_y).height,
                world.tile(plane, high_x, low_y).height,
                world.tile(plane, low_x, high_y).height,
                world.tile(plane, high_x, high_y).height,
            ]
            .into_iter()
            .sum::<i32>()
                / 4;
            let unit = scale * 0.5;
            if def.ambient.loop_sound.is_some() || !def.ambient.clips.is_empty() {
                ambience.push(AmbientSource {
                    position: [
                        -((y - 32) * 128 + length * 64) as f32 * unit,
                        ((x - 32) * 128 + width * 64) as f32 * unit,
                        ground as f32 * unit,
                    ],
                    half: [length as f32 * 64. * unit, width as f32 * 64. * unit],
                    ambient: def.ambient.clone(),
                });
            }
            let position = [
                -((y - 32) * 128 + length * 64 + def.offset[2]) as f32 * unit,
                ((x - 32) * 128 + width * 64 + def.offset[0]) as f32 * unit,
                (ground - def.offset[1]) as f32 * unit,
            ];
            let solid = !def.force_no_clip
                && match shape {
                    22 => def.clip == 1,
                    0..=3 | 9..=21 => def.clip != 0,
                    _ => false,
                };
            for &(model, model_shape) in &def.models {
                let model_config = collision.get(&model);
                if model_shape != lookup
                    || model_config.and_then(|config| config.skip) == Some(true)
                {
                    continue;
                }
                let orientations = match shape {
                    2 => vec![(rotation, !def.mirror, 0), (rotation + 1, def.mirror, 0)],
                    6 | 11 => vec![(rotation, def.mirror, -45)],
                    7 => vec![(rotation + 2, def.mirror, -45)],
                    8 => vec![(rotation, def.mirror, -45), (rotation + 2, def.mirror, -45)],
                    _ => vec![(rotation, def.mirror, 0)],
                };
                for (quadrant, mirror, extra_yaw) in orientations {
                    let yaw = -90 * quadrant + extra_yaw;
                    let mut model_scale = def.scale;
                    // RT4 scales along scene axes after the quarter-turn.
                    if quadrant & 1 != 0 {
                        model_scale.swap(0, 2);
                    }
                    let configured_contour =
                        model_config.is_some_and(|config| config.ground_contour);
                    let baked_contour =
                        configured_contour || (matches!(shape, 0..=3 | 9) && def.align_ground);
                    let align_ground = def.align_ground || configured_contour;
                    let contour = (align_ground && baked_contour)
                        .then(|| {
                            let heights = [
                                world.tile(plane, x, y).height,
                                world.tile(plane, x + 1, y).height,
                                world.tile(plane, x + 1, y + 1).height,
                                world.tile(plane, x, y + 1).height,
                            ];
                            (heights.map(|height| height + ground), yaw.rem_euclid(360))
                        })
                        .filter(|contour| contour.0 != [0; 4]);
                    let slope = if shape == 22 && def.align_ground && !baked_contour {
                        let gradient_x = (world.tile(plane, x, y + 1).height
                            - world.tile(plane, x, y).height)
                            as f32
                            / 128.;
                        let gradient_y = (world.tile(plane, x, y).height
                            - world.tile(plane, x + 1, y).height)
                            as f32
                            / 128.;
                        let (sin, cos) = (yaw as f32).to_radians().sin_cos();
                        [
                            -gradient_y
                                .mul_add(sin, gradient_x * cos)
                                .atan()
                                .to_degrees(),
                            gradient_x
                                .mul_add(-sin, gradient_y * cos)
                                .atan()
                                .to_degrees(),
                        ]
                    } else {
                        [0.; 2]
                    };
                    let mut model_position = position;
                    model_position[2] += model_config
                        .and_then(|config| config.ground_lift)
                        .unwrap_or_default();
                    if shape == 5 || (shape == 4 && matches!(model, 25171 | 25172 | 15265)) {
                        // Model-space +X points away from the wall for wall decorations.
                        let (sin, cos) = (yaw as f32).to_radians().sin_cos();
                        let displacement = if shape == 5 {
                            f32::from(wall_displacements.get(&tile).copied().unwrap_or(16))
                        } else {
                            8.
                        } * unit;
                        model_position[0] = sin.mul_add(-displacement, model_position[0]);
                        model_position[1] = cos.mul_add(displacement, model_position[1]);
                    }
                    if matches!(shape, 6..=8) {
                        let [dx, dz] = match quadrant & 3 {
                            0 => [45, -45],
                            1 => [-45, -45],
                            2 => [-45, 45],
                            _ => [45, 45],
                        };
                        model_position[0] = (dz as f32 * f32::from(def.scale[2]) / 128.)
                            .mul_add(-unit, model_position[0]);
                        model_position[1] = (dx as f32 * f32::from(def.scale[0]) / 128.)
                            .mul_add(unit, model_position[1]);
                    }
                    result.push(Placement {
                        model,
                        animation: def.animation,
                        position: model_position,
                        yaw,
                        slope,
                        contour,
                        solid: model_config.map_or(solid, |config| config.solid_for(solid)),
                        passable_to_players: model_config.is_some_and(|config| {
                            config.ladder.is_some()
                                || config.solid == Some(SolidMode::PassableToPlayers)
                        }) || def
                            .door
                            .unwrap_or_else(|| shape <= 3 && door_models.contains(&model)),
                        ladder: model_config
                            .and_then(|config| config.ladder)
                            .map(|endpoints| {
                                endpoints
                                    .map(|height| height * unit * f32::from(model_scale[1]) / 128.)
                            }),
                        scale: model_scale,
                        mirror,
                        colors: def.colors.clone(),
                        textures: def.textures.clone(),
                    });
                }
            }
        }
    }
    Ok(Scene {
        placements: result,
        ambience,
    })
}

#[cfg(test)]
mod tests {
    use super::ModelCollision;

    #[test]
    #[allow(clippy::unwrap_used, reason = "valid option combinations are fixtures")]
    fn surface_overrides_and_solid_modes_control_native_clipping() {
        for (config, cache_solid, expected) in [
            ("{}", true, true),
            (r#"{"solid":true}"#, false, true),
            (r#"{"surfaceprop":["default"]}"#, false, false),
            (r#"{"surfaceprop":["concrete"]}"#, false, true),
            (r#"{"surfaceprop":["wood"],"solid":false}"#, true, false),
            (r#"{"surfaceprop":["water"]}"#, true, false),
            (r#"{"solid":"passableToPlayers"}"#, false, true),
        ] {
            let parsed: ModelCollision = serde_json::from_str(config).unwrap();
            assert_eq!(parsed.solid_for(cache_solid), expected);
        }

        assert!(serde_json::from_str::<ModelCollision>(r#"{"passableToPlayers":true}"#).is_err());
    }
}
