// SPDX-License-Identifier: AGPL-3.0-or-later
//! Revision 530 scenery definitions and landscape placements.
#![allow(
    clippy::default_numeric_fallback,
    reason = "native opcode and tile constants infer their integer types"
)]
use crate::{
    binary::Reader,
    cache::Cache,
    terrain::{self, World},
};
use anyhow::{bail, ensure, Context as _, Result};
use std::collections::BTreeMap;

// Reference: RT4 LocType and 2009Scape LandscapeParser.
#[derive(Clone)]
/// One model instance derived from a landscape object.
pub(crate) struct Placement {
    /// Model archive identifier.
    pub model: u16,
    /// Placement origin in compiled Source coordinates.
    pub position: [f32; 3],
    /// Source yaw in degrees.
    pub yaw: i32,
    /// Whether this instance blocks movement in the game.
    pub solid: bool,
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
struct Definition {
    /// Model archive indices and placement shapes.
    models: Vec<(u16, u8)>,
    /// Footprint width and length in cache tiles.
    size: [i32; 2],
    /// Movement clipping mode.
    clip: u8,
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
}

impl Default for Definition {
    fn default() -> Self {
        Self {
            models: Vec::new(),
            size: [1; 2],
            clip: 2,
            force_no_clip: false,
            mirror: false,
            scale: [128; 3],
            offset: [0; 3],
            children: Vec::new(),
            colors: BTreeMap::new(),
            textures: BTreeMap::new(),
        }
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::min_ident_chars,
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
            2 | 30..=34 => reader.skip_string()?,
            14 | 15 => result.size[usize::from(code - 14)] = i32::from(reader.u8()?),
            17 => result.clip = 0,
            27 => result.clip = 1,
            18 | 21..=23 | 64 | 73 | 82 | 88..=91 | 94..=97 => {}
            19 | 28 | 29 | 39 | 69 | 75 | 81 | 101 => {
                let _: u8 = reader.u8()?;
            }
            24 | 60 | 68 | 93 | 102 => {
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
                result.offset[usize::from(code - 70)] =
                    i32::from(reader.u16()?.cast_signed()) * 4_i32;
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
            78 | 100 => {
                let _: &[u8] = reader.take(3)?;
            }
            79 => {
                let _: &[u8] = reader.take(5)?;
                let count = usize::from(reader.u8()?);
                let _: &[u8] = reader.take(count * 2)?;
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

/// Read the native landscape stream and expand each location into its model instances.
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
pub(crate) fn load(cache: &mut Cache, world: &World, scale: f32) -> Result<Vec<Placement>> {
    let Some(data) = terrain::named(cache, &format!("l{}_{}", world.x, world.y))? else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::new(&data);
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
        let def = load_definition(cache, u32::try_from(id)?)?;
        let mut tile = 0_usize;
        loop {
            let step = usize::from(reader.smart()?);
            if step == 0 {
                break;
            }
            tile = tile
                .checked_add(step - 1)
                .context("Landscape tile overflow")?;
            let code = reader.u8()?;
            let plane = tile >> 12;
            ensure!(plane < 4, "Invalid scenery plane {plane}");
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
                if model_shape != lookup {
                    continue;
                }
                let yaw = -90 * rotation - if shape == 11 { 45 } else { 0 };
                result.push(Placement {
                    model,
                    position,
                    yaw,
                    solid,
                    scale: def.scale,
                    mirror: def.mirror,
                    colors: def.colors.clone(),
                    textures: def.textures.clone(),
                });
                if shape == 2 || shape == 8 {
                    let mut second = result.last().context("Missing scenery corner")?.clone();
                    second.yaw += if shape == 2 { -90 } else { 180 };
                    result.push(second);
                }
            }
        }
    }
    reader.finish()?;
    Ok(result)
}
