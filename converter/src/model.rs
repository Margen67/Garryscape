// SPDX-License-Identifier: AGPL-3.0-or-later
//! Static meshes from the revision 530 model archive.
use crate::binary::Reader;
use anyhow::{bail, ensure, Context as _, Result};
use core::iter;

// Layout reference: RT4 RawModel.decodeOld and RawModel.decodeNew.
/// Decoded model face and its material bindings.
pub(crate) struct Face {
    /// Zero-based face vertex indices.
    pub indices: [usize; 3],
    /// Packed cache HSL color.
    pub color: u16,
    /// Native transparency (0 is opaque).
    pub transparency: u8,
    /// Optional cache texture identifier.
    pub texture: Option<u16>,
    /// Optional vertex indices defining texture coordinates.
    pub anchor: Option<[usize; 3]>,
    /// Whether the texture uses a non-vertex projection.
    pub projected: bool,
}

/// Decoded native model geometry.
pub(crate) struct Mesh {
    /// Native XYZ vertex positions.
    pub vertices: Vec<[i32; 3]>,
    /// Visible model faces.
    pub faces: Vec<Face>,
}

/// Represent an absent optional stream without allocating.
fn optional(data: &[u8]) -> Option<Reader<'_>> {
    (!data.is_empty()).then(|| Reader::new(data))
}

/// Decode the geometry and simple texture anchors from the old and extended binary formats.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::min_ident_chars,
    reason = "the cache lays out ordered byte streams"
)]
pub(crate) fn decode(data: &[u8]) -> Result<Mesh> {
    let extended = data.ends_with(&[255, 255]);
    let footer_length = if extended { 23_usize } else { 18_usize };
    let end = data
        .len()
        .checked_sub(footer_length)
        .context("Truncated model footer")?;
    let mut footer = Reader::new(&data[end..]);
    let vertex_count = usize::from(footer.u16()?);
    let face_count = usize::from(footer.u16()?);
    let anchor_count = usize::from(footer.u8()?);
    let face_flags = footer.u8()? & 1 != 0;
    let priority = footer.u8()? == 255;
    let alpha = footer.u8()? == 1;
    let face_skin = footer.u8()? == 1;
    let separate_textures = extended && footer.u8()? == 1;
    let vertex_skin = footer.u8()? == 1;
    let widths = [footer.u16()?, footer.u16()?, footer.u16()?].map(usize::from);
    let index_width = usize::from(footer.u16()?);
    let map_width = if extended {
        usize::from(footer.u16()?)
    } else {
        0
    };

    let mut stream = Reader::new(&data[..end]);
    let map_types = if extended {
        stream.take(anchor_count)?
    } else {
        &[]
    };
    let vertex_flags = stream.take(vertex_count)?;
    let early_face_flags = extended && face_flags;
    let mut types = optional(stream.take(if early_face_flags { face_count } else { 0 })?);
    let index_types = stream.take(face_count)?;
    let _: &[u8] = stream.take(if priority { face_count } else { 0 })?;
    let _: &[u8] = stream.take(if face_skin { face_count } else { 0 })?;
    if !extended && face_flags {
        types = optional(stream.take(face_count)?);
    }
    let _: &[u8] = stream.take(if vertex_skin { vertex_count } else { 0 })?;
    let mut alphas = optional(stream.take(if alpha { face_count } else { 0 })?);
    let mut index_deltas = Reader::new(stream.take(index_width)?);
    let mut texture_ids =
        optional(stream.take(if separate_textures { face_count * 2 } else { 0 })?);
    let mut texture_maps = optional(stream.take(map_width)?);
    let mut colors = Reader::new(stream.take(face_count * 2)?);
    let old_anchors = if extended {
        &[]
    } else {
        stream.take(anchor_count * 6)?
    };
    let mut coords = [
        Reader::new(stream.take(widths[0])?),
        Reader::new(stream.take(widths[1])?),
        Reader::new(stream.take(widths[2])?),
    ];
    let mut anchor_stream = if extended {
        stream
    } else {
        Reader::new(old_anchors)
    };
    let mut anchors = Vec::with_capacity(anchor_count);
    for mapping in map_types
        .iter()
        .copied()
        .chain(iter::repeat(0))
        .take(anchor_count)
    {
        anchors.push(if mapping == 0 {
            Some(
                [
                    anchor_stream.u16()?,
                    anchor_stream.u16()?,
                    anchor_stream.u16()?,
                ]
                .map(usize::from),
            )
        } else {
            None
        });
    }

    let mut vertices = Vec::with_capacity(vertex_count);
    let mut point = [0_i32; 3];
    for &flags in vertex_flags {
        for (axis, (value, delta)) in point.iter_mut().zip(&mut coords).enumerate() {
            if flags & (1_u8 << axis) != 0 {
                *value = value
                    .checked_add(delta.signed_smart()?)
                    .context("Model vertex overflow")?;
            }
        }
        vertices.push(point);
    }

    let mut faces = Vec::with_capacity(face_count);
    let mut last = 0_i32;
    let mut indices = [0_usize; 3];
    let mut next_index = || -> Result<usize> {
        last = last
            .checked_add(index_deltas.signed_smart()?)
            .context("Model index overflow")?;
        usize::try_from(last).context("Negative model index")
    };
    for &kind in index_types {
        indices = match kind {
            1 => [next_index()?, next_index()?, next_index()?],
            2 => [indices[0], indices[2], next_index()?],
            3 => [indices[2], indices[1], next_index()?],
            4 => [indices[1], indices[0], next_index()?],
            _ => bail!("Invalid model triangle index type {kind}"),
        };
        ensure!(
            indices.iter().all(|&index| index < vertex_count),
            "Model vertex index out of range"
        );
        let info = types.as_mut().map(Reader::u8).transpose()?.unwrap_or(0);
        let opacity = alphas.as_mut().map(Reader::u8).transpose()?.unwrap_or(0);
        let color = colors.u16()?;
        let (texture, anchor_id) = if extended {
            let texture = texture_ids
                .as_mut()
                .map(Reader::u16)
                .transpose()?
                .and_then(|id| id.checked_sub(1));
            let anchor_id = if texture.is_some() {
                texture_maps
                    .as_mut()
                    .map(Reader::u8)
                    .transpose()?
                    .and_then(|id| id.checked_sub(1))
            } else {
                None
            };
            (texture, anchor_id)
        } else if info & 2 != 0 {
            (Some(color), Some(info >> 2_i32))
        } else {
            (None, None)
        };
        let anchor = anchor_id.and_then(|id| anchors.get(usize::from(id)).copied().flatten());
        if opacity < 255 && (!extended || info != 2) {
            faces.push(Face {
                indices,
                transparency: opacity,
                color: if !extended && texture.is_some() {
                    127
                } else {
                    color
                },
                texture,
                anchor,
                projected: anchor_id
                    .and_then(|id| map_types.get(usize::from(id)))
                    .is_some_and(|&mapping| mapping != 0),
            });
        }
    }
    Ok(Mesh { vertices, faces })
}
