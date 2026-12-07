// SPDX-License-Identifier: AGPL-3.0-or-later
//! Static meshes from the revision 530 model archive.
use crate::binary::Reader;
use anyhow::{bail, ensure, Context as _, Result};
use core::iter;
use std::collections::{BTreeMap, BTreeSet};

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

/// Return undirected edges, welding exactly coincident native positions.
fn edges([first, second, third]: [[i32; 3]; 3]) -> [[[i32; 3]; 2]; 3] {
    [[first, second], [second, third], [third, first]].map(|mut edge| {
        edge.sort_unstable();
        edge
    })
}

/// Whether a horizontal face has downward winding in model space.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "wide integer arithmetic for native winding"
)]
fn faces_down([first, second, third]: [[i32; 3]; 3]) -> bool {
    let [ax, ay, az] = first.map(i128::from);
    let [bx, by, bz] = second.map(i128::from);
    let [cx, cy, cz] = third.map(i128::from);
    ay == by && ay == cy && (bx - ax) * (cz - az) < (bz - az) * (cx - ax)
}

/// Find inclusive bounds along native east and north axes.
#[allow(
    clippy::indexing_slicing,
    reason = "native vertex indices and XZ axes are valid"
)]
fn horizontal_bounds(points: impl Iterator<Item = [i32; 3]>) -> [[i32; 2]; 2] {
    points.fold([[i32::MAX, i32::MIN]; 2], |mut bounds, [east, _, north]| {
        for (range, coordinate) in bounds.iter_mut().zip([east, north]) {
            range[0] = range[0].min(coordinate);
            range[1] = range[1].max(coordinate);
        }
        bounds
    })
}

impl Mesh {
    /// Remove untextured underside rectangles with one attached edge and a large overhang.
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        clippy::min_ident_chars,
        reason = "compare native bounds and use validated face indices"
    )]
    pub(crate) fn remove_underside_cards(&mut self) {
        let positions = |face: &Face| face.indices.map(|index| self.vertices[index]);
        let mut candidates = BTreeMap::<[[i32; 3]; 2], Vec<usize>>::new();
        for (index, face) in self.faces.iter().enumerate() {
            if face.texture.is_none() && face.transparency == 0 && faces_down(positions(face)) {
                for edge in edges(positions(face)) {
                    candidates.entry(edge).or_default().push(index);
                }
            }
        }
        if candidates.values().all(|faces| faces.len() < 2) {
            return;
        }
        let mut attachments = BTreeMap::<[[i32; 3]; 2], usize>::new();
        for face in &self.faces {
            for edge in edges(positions(face)) {
                let count = attachments.entry(edge).or_default();
                *count = count.saturating_add(1);
            }
        }

        let mut removed = BTreeSet::new();
        for (diagonal, faces) in candidates {
            let &[first, second] = faces.as_slice() else {
                continue;
            };
            let pair = [&self.faces[first], &self.faces[second]];
            if pair[0].color != pair[1].color || attachments.get(&diagonal) != Some(&2) {
                continue;
            }
            let corners: BTreeSet<_> = pair.into_iter().flat_map(positions).collect();
            let [east, north] = horizontal_bounds(corners.iter().copied());
            if corners.len() != 4
                || !corners
                    .iter()
                    .all(|&[x, _, z]| east.contains(&x) && north.contains(&z))
            {
                continue;
            }
            let joined = pair
                .into_iter()
                .flat_map(|face| edges(positions(face)))
                .filter(|edge| {
                    *edge != diagonal && attachments.get(edge).is_some_and(|count| *count > 1)
                })
                .count();
            if joined != 1 {
                continue;
            }
            let body = horizontal_bounds(
                self.faces
                    .iter()
                    .enumerate()
                    .filter(|entry| entry.0 != first && entry.0 != second)
                    .flat_map(|(_, face)| positions(face)),
            );
            if [east, north]
                .into_iter()
                .zip(body)
                .any(|([low, high], [body_low, body_high])| {
                    let span = i64::from(high) - i64::from(low);
                    let overhang = (i64::from(body_low) - i64::from(low))
                        .max(i64::from(high) - i64::from(body_high));
                    span >= 32 && overhang >= 16 && overhang * 4 >= span
                })
            {
                let _: bool = removed.insert(first);
                let _: bool = removed.insert(second);
            }
        }
        let mut index = 0_usize;
        self.faces.retain(|_| {
            let keep = !removed.contains(&index);
            index = index.saturating_add(1);
            keep
        });
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underside_card_requires_overhang_and_an_open_boundary() {
        let face = |indices| Face {
            indices,
            color: 5408,
            transparency: 0,
            texture: None,
            anchor: None,
            projected: false,
        };
        let vertices: Vec<[i32; 3]> = vec![
            [64, 0, -64],
            [-39, 0, -64],
            [-39, 0, 64],
            [64, 0, 64],
            [-64, 0, -63],
            [-35, -60, 50],
            [64, -40, 64],
        ];
        let faces = || {
            vec![
                face([0, 1, 2]),
                face([0, 2, 3]),
                face([4, 1, 2]),
                face([4, 2, 5]),
            ]
        };
        let mut open = Mesh {
            vertices: vertices.clone(),
            faces: faces(),
        };
        open.remove_underside_cards();
        assert_eq!(open.faces.len(), 2);

        let mut supported = Mesh {
            vertices,
            faces: faces(),
        };
        supported.faces.push(face([3, 2, 6]));
        supported.remove_underside_cards();
        assert_eq!(supported.faces.len(), 5);
    }
}
