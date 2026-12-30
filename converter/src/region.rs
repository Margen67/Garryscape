// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native terrain geometry and decoded native textures.
use crate::{
    binary::Reader,
    cache::Cache,
    terrain::{self, World},
    textures::{Texture, Textures},
};
use anyhow::{bail, ensure, Context as _, Result};
use std::{collections::BTreeMap, rc::Rc};

/// Packed RGBA pixels, atlas dimensions, image metadata and source-ID rectangles.
#[allow(
    unmarked_unchecked_type_aliases,
    reason = "concrete alias has no generic bounds"
)]
type PackedAtlas = (Vec<u8>, [usize; 2], BTreeMap<i32, [usize; 4]>);
/// Deduplicate and pack native images without resizing or padding.
#[allow(
    clippy::indexing_slicing,
    reason = "indices follow validated native tables and allocated image dimensions"
)]
#[allow(
    clippy::absolute_paths,
    reason = "qualified names identify the format or IO operation directly"
)]
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "preserve native fixed-point truncation, bounded coordinate math and separate floating-point rounding"
)]
fn pack(textures: &BTreeMap<i32, Rc<Texture>>, control_side: Option<usize>) -> Result<PackedAtlas> {
    let mut unique: Vec<(usize, Option<&Texture>, Vec<i32>)> = vec![];
    for (&id, image) in textures {
        ensure!(
            image.pixels.len() == image.size * image.size,
            "Invalid native texture dimensions"
        );
        if let Some(&mut (_, _, ref mut ids)) = unique.iter_mut().find(|&&mut (size, other, _)| {
            size == image.size && other.is_some_and(|texture| texture.pixels == image.pixels)
        }) {
            ids.push(id);
        } else {
            unique.push((image.size, Some(image), vec![id]));
        }
    }
    // Power-of-two native images pack on shelves, without gutters or extrusion.
    unique.sort_by_key(|&(size, _, _)| core::cmp::Reverse(size));
    if let Some(size) = control_side {
        // The reserved ID sorted before native IDs when sizes tied.
        let position = unique.partition_point(|&(other_size, _, _)| other_size > size);
        unique.insert(position, (size, None, vec![crate::blending::CONTROL_ID]));
    }
    let mut side = 128_usize;
    let placements = loop {
        let (mut x, mut y, mut row) = (0, 0, 0);
        let mut placements = vec![];
        let mut fits = true;
        for &(size, _, _) in &unique {
            if x + size > side {
                x = 0;
                y += row;
                row = 0;
            }
            if y + size > side || size > side {
                fits = false;
                break;
            }
            placements.push([x, y, size, size]);
            x += size;
            row = row.max(size);
        }
        if fits {
            break placements;
        }
        side *= 2;
        ensure!(
            side <= 8192,
            "Native textures exceed one 8192px atlas; no resize is permitted"
        );
    };
    // Crop only unused atlas space. Keep every packed image (including its
    // transparent pixels), rectangle origin and native dimensions unchanged.
    let width = placements
        .iter()
        .map(|r| r[0] + r[2])
        .max()
        .unwrap_or(2)
        .max(2)
        .next_power_of_two();
    let height = placements
        .iter()
        .map(|r| r[1] + r[3])
        .max()
        .unwrap_or(2)
        .max(2)
        .next_power_of_two();
    let mut pixels = vec![0_u8; width * height * 4];

    let mut ids = BTreeMap::new();
    for ((_, source_image, source_ids), rect) in unique.into_iter().zip(placements) {
        for id in &source_ids {
            let _previous = ids.insert(*id, rect);
        }
        let Some(image) = source_image else { continue };
        for y in 0..image.size {
            for x in 0..image.size {
                let dst = ((rect[1] + y) * width + rect[0] + x) * 4;
                pixels[dst..dst + 4].copy_from_slice(&image.pixels[y * image.size + x]);
            }
        }
    }
    Ok((pixels, [width, height], ids))
}

/// Original images and mask controls for one region.
#[derive(Default)]
pub(crate) struct Atlas {
    /// RGBA data.
    pub pixels: Vec<u8>,
    /// Power of two dimensions.
    pub size: [usize; 2],
    /// Placement by source ID.
    pub rects: BTreeMap<i32, [usize; 4]>,
    /// Packed region coordinates.
    pub region: i32,
}
/// Read and validate the shared texture overrides once per conversion.
pub(crate) fn texture_overrides() -> Result<BTreeMap<i32, String>> {
    let entries: BTreeMap<i32, String> =
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/textures.json")))?;
    for (id, prop) in &entries {
        ensure!(
            !prop.is_empty() && prop.bytes().all(|ch| ch.is_ascii_lowercase() || ch == b'_'),
            "Invalid surface property {prop:?} for texture {id}"
        );
    }
    Ok(entries)
}
/// Native overlay or underlay material definition.
#[derive(Clone, Debug)]
pub(crate) struct Floor {
    /// Packed 24-bit native floor color.
    pub rgb: u32,
    /// Overlay interpolation.
    pub blend: bool,
    /// Native blending priority.
    pub priority: u8,
    /// Native water distance tint.
    pub water_color: u32,
    /// Procedural texture ID, or -1 for an untextured floor.
    pub texture: i32,
    /// Native texture repeat scale.
    pub scale: f32,
}
impl Floor {
    /// Calculate the native floor multiplier from texture brightness metadata.
    #[allow(
        clippy::indexing_slicing,
        reason = "indices follow validated native tables and allocated image dimensions"
    )]
    #[allow(
        clippy::absolute_paths,
        reason = "qualified names identify the format or IO operation directly"
    )]
    #[allow(
        clippy::min_ident_chars,
        reason = "retain coordinate and channel notation shared with the native reference algorithm"
    )]
    #[allow(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        clippy::float_arithmetic,
        clippy::suboptimal_flops,
        reason = "preserve native fixed-point truncation, bounded coordinate math and separate floating-point rounding"
    )]
    pub(crate) fn tint(&self, texture: Option<&Texture>) -> [f32; 4] {
        let mut tint = [1.; 4];
        for (c, shift) in [(0, 16_i32), (1, 8_i32), (2, 0_i32)] {
            let base = ((self.rgb >> shift) & 255) as f32;
            let brightness = texture.map_or(0., |t| f32::from(t.brightness));
            let boost = texture.map_or(0., |t| f32::from(t.boost));
            tint[c] = (base * (256. - brightness) + 255. * brightness) / 256. / 255.
                * (256. + boost)
                / 256.;
        }
        tint
    }
    /// Decode an overlay or underlay floor definition.
    #[allow(
        clippy::min_ident_chars,
        reason = "retain coordinate and channel notation shared with the native reference algorithm"
    )]
    fn decode(data: &[u8], overlay: bool) -> Result<Self> {
        let mut r = Reader::new(data);
        let mut f = Self {
            rgb: 0,
            priority: 8,
            blend: false,
            water_color: 0x12_2b_3d,
            texture: -1,
            scale: 128.,
        };
        loop {
            let op = r.u8()?;
            match (overlay, op) {
                (_, 0) => break,
                (_, 1) => f.rgb = r.u24()?,
                (false, 2) | (true, 3) => {
                    let id = r.u16()?;
                    f.texture = if id == 65535 { -1_i32 } else { i32::from(id) };
                }
                (false, 3) | (true, 9) => f.scale = f32::from(r.u16()?),
                (true, 2) => f.texture = i32::from(r.u8()?),
                (false, 4) | (true, 5 | 8 | 10) => {}
                (true, 13) => f.water_color = r.u24()?,
                (true, 7) => {
                    let _consumed = r.u24()?;
                }
                (true, 11) => f.priority = r.u8()?,
                (true, 12) => f.blend = true,
                (true, 14) => {
                    let _consumed = r.u8()?;
                }
                _ => bail!(
                    "Unknown {} floor opcode {op}",
                    if overlay { "overlay" } else { "underlay" }
                ),
            }
        }
        r.finish()?;
        ensure!(f.scale > 0., "Invalid texture scale");
        Ok(f)
    }
}
/// One terrain vertex with position, normal and native UV coordinates.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Vertex {
    /// Scaled Source-space position.
    pub pos: [f32; 3],
    /// Unit surface normal.
    pub normal: [f32; 3],
    /// Native independently repeating texture coordinates.
    pub uv: [f32; 2],
}
/// One native terrain triangle and its material/control bindings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Triangle {
    /// Original triangle vertices in export winding order.
    pub vertices: [Vertex; 3],
    /// Whether this surface uses the water shader.
    pub water: bool,
    /// Index into the exported material definitions.
    pub material: usize,
    /// Whether this triangle belongs to the underwater map group.
    pub underwater: bool,
    /// Whether players can hit a flat underside from a lower terrain floor.
    pub overhead: bool,
}
/// Shader parameters for one native terrain material.
#[derive(Clone, serde::Serialize)]
pub(crate) struct Surface {
    /// Native RGBA multiplier derived from floor and texture metadata.
    pub tint: [f32; 4],
    /// Procedural texture ID, or -1 for an untextured floor.
    pub texture: i32,
    /// Whether this surface uses the water shader.
    pub water: bool,
    /// Surface property identified by a liquid texture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liquid: Option<&'static str>,
    /// Native water distance tint, when applicable.
    #[serde(rename = "waterColor", skip_serializing_if = "Option::is_none")]
    pub water_color: Option<[f32; 3]>,
    /// Native texture repeat scale.
    pub scale: f32,
}
/// Complete terrain geometry, native textures and export metadata.
#[allow(
    clippy::absolute_paths,
    reason = "qualified names identify the format or IO operation directly"
)]
pub(crate) struct RegionMesh {
    /// Native terrain triangles, including underwater terrain.
    pub triangles: Vec<Triangle>,
    /// Source units per native height-map unit, multiplied by two.
    pub scale: f32,
    /// Decoded textures keyed by cache ID.
    pub atlas: Atlas,
    /// Shared texture references.
    pub images: BTreeMap<i32, Rc<Texture>>,
    /// Number of source texture images requested by the region.
    pub tiles: usize,
    /// Minimum and maximum Source-space positions.
    pub bounds: [[f32; 3]; 2],
    /// Triangle counts for the four surface planes.
    pub plane_triangles: [usize; 4],
    /// Number of triangles decoded from underwater terrain.
    pub underwater_triangles: usize,
    /// Native terrain materials.
    pub materials: Vec<Surface>,
}

/// Decoded floor definitions shared by every region in the cache namespace.
pub(crate) struct Floors {
    /// Underlay definitions keyed by tile ID.
    under: BTreeMap<u8, Floor>,
    /// Overlay definitions keyed by tile ID.
    over: BTreeMap<u8, Floor>,
}

impl Floors {
    /// Read both native definition groups.
    pub(crate) fn load(cache: &mut Cache) -> Result<Self> {
        let group = |reader: &mut Cache, archive_group, overlay| -> Result<BTreeMap<u8, Floor>> {
            reader
                .group(2, archive_group)?
                .into_iter()
                .map(|(id, bytes)| {
                    let index = u8::try_from(id.saturating_add(1) & 255)?;
                    Ok((index, Floor::decode(&bytes, overlay)?))
                })
                .collect()
        };
        Ok(Self {
            under: group(cache, 1, false)?,
            over: group(cache, 4, true)?,
        })
    }
}
/// Convert one region to native triangles and decoded textures.
#[allow(
    clippy::cognitive_complexity,
    reason = "mirror native shape and opcode dispatch without changing its evaluation"
)]
#[allow(
    clippy::too_many_lines,
    reason = "keep native opcode dispatch and ordered conversion stages together"
)]
#[allow(
    clippy::indexing_slicing,
    reason = "indices follow validated native tables and allocated image dimensions"
)]
#[allow(
    clippy::float_cmp,
    reason = "exact native vertex and material identity; approximate equality would merge distinct data"
)]
#[allow(
    clippy::print_stderr,
    reason = "the CLI reports errors and decoding progress to stderr"
)]
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
#[allow(
    clippy::absolute_paths,
    reason = "qualified names identify the format or IO operation directly"
)]
#[allow(
    clippy::shadow_unrelated,
    reason = "each loop or conversion stage scopes its own intermediate values"
)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "preserve native fixed-point truncation, bounded coordinate math and separate floating-point rounding"
)]
pub(crate) fn build(
    cache: &mut Cache,
    world: &World,
    scale: f32,
    floors: &Floors,
    textures: &mut Textures,
    overrides: &BTreeMap<i32, String>,
) -> Result<RegionMesh> {
    let mut needed = std::collections::BTreeSet::new();
    for layer in 0..5 {
        let uw = layer == 4;
        let p = if uw { 0 } else { layer };
        for x in 0_i32..64_i32 {
            for y in 0_i32..64_i32 {
                let tile = if uw {
                    let Some(t) = world.underwater_tile(x, y) else {
                        continue;
                    };
                    t
                } else {
                    world.tile(p, x, y)
                };
                for (overlay, id) in [(false, tile.under), (true, tile.over)] {
                    if id != 0 {
                        let f = (if overlay { &floors.over } else { &floors.under })
                            .get(&id)
                            .context("Missing floor definition")?;
                        if f.texture >= 0_i32 {
                            let _consumed = needed.insert(f.texture);
                        }
                    }
                }
            }
        }
    }
    let mut blending = crate::blending::Blending::build(world, &floors.under, &floors.over);
    for floor in blending.floors.values() {
        if floor.texture >= 0_i32 {
            let _consumed = needed.insert(floor.texture);
        }
    }
    for &id in &needed {
        textures.load(cache, id)?;
    }
    let images = needed
        .iter()
        .filter_map(|id| textures.image(*id).map(|image| (*id, Rc::clone(image))))
        .collect();
    blending.tints = blending
        .floors
        .iter()
        .map(|(&id, f)| (id, f.tint(textures.image(f.texture).map(Rc::as_ref))))
        .collect();
    let control_side = blending.control_side()?;
    let (mut pixels, [width, height], rects) = pack(&images, Some(control_side))?;
    blending.rect = rects[&crate::blending::CONTROL_ID];
    let controls = blending.encode(&rects)?;
    ensure!(
        controls.len() <= control_side * control_side,
        "Blend controls exceed their reserved rectangle"
    );
    for (y, row) in controls.chunks(control_side).enumerate() {
        let dst = ((blending.rect[1] + y) * width + blending.rect[0]) * 4;
        let bytes = row.as_flattened();
        pixels[dst..dst + bytes.len()].copy_from_slice(bytes);
    }
    let mut materials: Vec<Surface> = vec![];
    let mut triangles = vec![];
    let mut tiles = 0;
    let mut bounds = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
    let mut plane_triangles = [0; 4];
    let mut underwater_triangles = 0;
    for layer in 0..5 {
        let uw = layer == 4;
        let p = if uw { 0 } else { layer };
        let mut corner_normals = vec![None; 65 * 65];
        for x in 0_i32..64_i32 {
            for y in 0_i32..64_i32 {
                let tile = if uw {
                    let Some(t) = world.underwater_tile(x, y) else {
                        continue;
                    };
                    t
                } else {
                    world.tile(p, x, y)
                };
                if tile.under == 0 && tile.over == 0 {
                    continue;
                }
                tiles += 1;
                let shape = if tile.over == 0 {
                    0
                } else {
                    tile.shape as usize + 1
                };
                ensure!(shape < 13, "Invalid tile shape");
                let points = terrain::VERTICES[shape]
                    .iter()
                    .map(|&c| terrain::vertex(c, tile.rotation))
                    .collect::<Vec<_>>();
                let corners = [
                    (x, y),
                    (x + 1_i32, y),
                    (x + 1_i32, y + 1_i32),
                    (x, y + 1_i32),
                ];
                let heights = corners.map(|(x, y)| world.layer_tile(uw, p, x, y).height);
                let surface_heights = corners.map(|(x, y)| world.tile(0, x, y).height);
                let normals = corners.map(|(x, y)| {
                    *corner_normals[x as usize * 65 + y as usize]
                        .get_or_insert_with(|| world.layer_normal(uw, p, x, y))
                });
                for f in terrain::FACES[shape].as_chunks::<4>().0 {
                    let overlay = f[0] == 1;
                    let id = if overlay { tile.over } else { tile.under };
                    if id == 0 {
                        continue;
                    }
                    let floor = (if overlay { &floors.over } else { &floors.under })
                        .get(&id)
                        .context("Missing face floor")?;
                    if floor.rgb == 0x00ff_00ff && floor.texture < 0_i32 {
                        continue;
                    }
                    let texture = textures.image(floor.texture).map(Rc::as_ref);
                    let liquid = match overrides.get(&floor.texture).map(String::as_str) {
                        Some("slime") => Some("slime"),
                        Some("water") => Some("water"),
                        _ if texture.is_some_and(|t| t.effect == 4) => Some("water"),
                        _ => None,
                    };
                    let water = !uw && liquid.is_some();
                    let mut tint = floor.tint(texture);
                    if water {
                        tint[3] = 0.55;
                    }
                    let surface = Surface {
                        tint,
                        texture: floor.texture,
                        water,
                        liquid,
                        water_color: water.then(|| {
                            [16_i32, 8_i32, 0_i32]
                                .map(|shift| ((floor.water_color >> shift) & 255) as f32 / 255.)
                        }),
                        scale: floor.scale,
                    };
                    let material = materials
                        .iter()
                        .position(|m| {
                            m.texture == surface.texture
                                && m.tint == surface.tint
                                && m.water_color == surface.water_color
                                && m.scale == surface.scale
                        })
                        .unwrap_or_else(|| {
                            let i = materials.len();
                            materials.push(surface);
                            i
                        });
                    let unit = 0.5 * scale;
                    let vertices = core::array::from_fn(|i| {
                        let index = f[i + 1];
                        let (xy, w) = points[if index < 4 {
                            (index + 4 - tile.rotation as usize) & 3
                        } else {
                            index
                        }];
                        let vertex_heights = if uw
                            && !overlay
                            && tile.over != 0
                            && terrain::shoreline_vertex(tile.shape, tile.rotation, xy)
                        {
                            surface_heights
                        } else {
                            heights
                        };
                        let z = terrain::hd_height(vertex_heights, xy);
                        let pos = [
                            (x as f32 + xy[0] - 32.) * 128. * unit,
                            (y as f32 + xy[1] - 32.) * 128. * unit,
                            z * unit,
                        ];
                        let normal = terrain::normalize(core::array::from_fn(|c| {
                            (0..4).map(|j| normals[j][c] * w[j]).sum()
                        }));
                        let uv = [(layer * 64 + x as usize) as f32, y as f32];
                        for c in 0..3 {
                            bounds[0][c] = bounds[0][c].min(pos[c]);
                            bounds[1][c] = bounds[1][c].max(pos[c]);
                        }
                        Vertex { pos, normal, uv }
                    });
                    let [a, b, c] = vertices;
                    let area = (b.pos[0] - a.pos[0]) * (c.pos[1] - a.pos[1])
                        - (b.pos[1] - a.pos[1]) * (c.pos[0] - a.pos[0]);
                    let vertices = if area < 0. { [a, c, b] } else { [a, b, c] };
                    triangles.push(Triangle {
                        vertices,
                        water,
                        material,
                        underwater: uw,
                        overhead: !uw && p > 0,
                    });
                    if uw {
                        underwater_triangles += 1;
                    } else {
                        plane_triangles[p] += 1;
                    }
                }
            }
        }
    }
    ensure!(!triangles.is_empty(), "No native terrain geometry");
    eprintln!(
        "Native geometry: {} surface + {underwater_triangles} underwater triangles; {} decoded textures",
        plane_triangles.iter().sum::<usize>(), needed.len()
    );
    Ok(RegionMesh {
        scale,
        triangles,
        images,
        atlas: Atlas {
            pixels,
            size: [width, height],
            rects,
            region: world.x + 256 * world.y,
        },
        tiles,
        bounds,
        plane_triangles,
        underwater_triangles,
        materials,
    })
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::modulo_arithmetic,
    clippy::unwrap_used,
    reason = "test fixtures use exact values, fixed indexes and panic on unexpected failures"
)]
mod tests {
    use super::*;
    #[test]
    #[allow(
        clippy::min_ident_chars,
        reason = "retain coordinate and channel notation shared with the native reference algorithm"
    )]
    fn unsigned_overlay_id() {
        let f = Floor::decode(&[1, 0x60, 0x60, 0x58, 3, 1, 45, 0], true).unwrap();
        assert_eq!(f.texture, 301_i32);
    }
}
