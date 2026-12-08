// SPDX-License-Identifier: AGPL-3.0-or-later
//! Static meshes from the revision 530 model archive.
mod uv;
use crate::binary::Reader;
use anyhow::{bail, ensure, Context as _, Result};
use std::collections::{BTreeMap, BTreeSet};

// Layout reference: RT4 RawModel.decodeOld and RawModel.decodeNew.
#[derive(Clone, PartialEq)]
/// Decoded model face and its material bindings.
pub(crate) struct Face {
    /// Zero-based face vertex indices.
    pub indices: [usize; 3],
    /// Packed cache HSL color.
    pub color: u16,
    /// Skin group used by native face animations.
    pub skin: Option<u8>,
    /// Native transparency (0 is opaque).
    pub transparency: u8,
    /// Optional cache texture identifier.
    pub texture: Option<u16>,
    /// Index of the native texture projection, when present.
    pub mapping: Option<u8>,
    /// Cached texture coordinates in the original face winding.
    pub uv: Option<[[f32; 2]; 3]>,
}

#[derive(Clone, PartialEq)]
/// Decoded native model geometry.
pub(crate) struct Mesh {
    /// Native XYZ vertex positions.
    pub vertices: Vec<[i32; 3]>,
    /// Native skin group for each vertex when present.
    pub vertex_groups: Vec<u8>,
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

/// The plane of a nearly horizontal face with downward winding in native coordinates.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "geometric comparisons use native coordinates and tolerate small cache rounding"
)]
fn underside([first, second, third]: [[i32; 3]; 3]) -> Option<[f64; 4]> {
    let [ax, ay, az] = first.map(f64::from);
    let [bx, by, bz] = second.map(f64::from);
    let [cx, cy, cz] = third.map(f64::from);
    let [ux, uy, uz] = [bx - ax, by - ay, bz - az];
    let [vx, vy, vz] = [cx - ax, cy - ay, cz - az];
    let [nx, ny, nz] = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
    (ny > 0. && (nx * nx + nz * nz) * 49. < ny * ny).then(|| {
        let east = nx / ny;
        let north = nz / ny;
        [east, 1.0_f64, north, -(east * ax + ay + north * az)]
    })
}

/// Signed height relative to an underside plane.
#[allow(
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "measure native distance to the reference plane"
)]
fn distance([east, up, north, offset]: [f64; 4], [x, y, z]: [i32; 3]) -> f64 {
    east * f64::from(x) + up * f64::from(y) + north * f64::from(z) + offset
}

/// Find inclusive XYZ bounds in native coordinates.
#[allow(clippy::indexing_slicing, reason = "fixed-size coordinate bounds")]
fn bounds(points: impl Iterator<Item = [i32; 3]>) -> [[i32; 2]; 3] {
    points.fold([[i32::MAX, i32::MIN]; 3], |mut ranges, point| {
        for (range, coordinate) in ranges.iter_mut().zip(point) {
            range[0] = range[0].min(coordinate);
            range[1] = range[1].max(coordinate);
        }
        ranges
    })
}

/// Check whether a flat patch is a loose sheet or extends beyond its single support.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::float_arithmetic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "inspect the support topology and bounds of validated native mesh faces"
)]
fn is_card(
    patch: &BTreeSet<usize>,
    points: &[[[i32; 3]; 3]],
    links: &BTreeMap<[[i32; 3]; 2], Vec<usize>>,
    plane: [f64; 4],
    base: i32,
) -> bool {
    let corners = || patch.iter().flat_map(|&face| points[face]);
    let [[west, east], _, [south, north]] = bounds(corners());
    let span = |low, high| i64::from(high) - i64::from(low);
    if span(west, east) < 32 || span(south, north) < 32 {
        return false;
    }
    let mut open = 0_usize;
    let mut attached = 0_usize;
    let mut branch_edges = 0_usize;
    let patch_edges: BTreeSet<_> = patch.iter().flat_map(|&face| edges(points[face])).collect();
    for edge in patch_edges {
        let Some(neighbors) = links.get(&edge) else {
            continue;
        };
        let external = neighbors
            .iter()
            .copied()
            .filter(|other| !patch.contains(other));
        let mut outside = false;
        let mut lower = false;
        let mut upper = false;
        for other in external {
            outside = true;
            for point in points[other] {
                let gap = distance(plane, point);
                lower |= gap > 4.0_f64;
                upper |= gap < -4.0_f64;
            }
        }
        if outside {
            attached += 1;
            branch_edges += usize::from(lower && upper);
        } else {
            open += usize::from(neighbors.len() == 1);
        }
    }
    if open < 3 || attached > 2 {
        return false;
    }
    // The sheet sprouts from an existing crease that already connects the
    // surfaces above and below it, as in the underside of a tree canopy.
    if attached != 0 && attached == branch_edges {
        return true;
    }
    let body = || {
        points
            .iter()
            .enumerate()
            .filter(|entry| !patch.contains(&entry.0))
            .flat_map(|(_, triangle)| triangle.iter().copied())
    };
    if attached == 0 {
        // A detached card at the model base cuts through grounded geometry.
        // A freestanding sheet above or below the rest of the mesh is retained.
        return corners().all(|[_, y, _]| i64::from(base) - i64::from(y) <= 2)
            && body().any(|[x, y, z]| {
                y >= base.saturating_sub(2) && x > west && x < east && z > south && z < north
            })
            && body().any(|[_, y, _]| y <= base.saturating_sub(16));
    }
    let [[body_west, body_east], _, [body_south, body_north]] = bounds(body());
    attached == 1
        && [
            (west, east, body_west, body_east),
            (south, north, body_south, body_north),
        ]
        .into_iter()
        .any(|(low, high, body_low, body_high)| {
            let overhang =
                span(body_low.min(low), body_low).max(span(body_high, body_high.max(high)));
            overhang >= 16 && overhang * 4 >= span(low, high)
        })
}

impl Mesh {
    /// Remove nearly planar downward sheets with open edges and little structural support.
    #[allow(
        clippy::float_arithmetic,
        clippy::indexing_slicing,
        reason = "grow patches from validated native face indices"
    )]
    pub(crate) fn remove_underside_cards(&mut self) {
        let points: Vec<_> = self
            .faces
            .iter()
            .map(|face| face.indices.map(|index| self.vertices[index]))
            .collect();
        let planes: Vec<_> = points.iter().copied().map(underside).collect();
        if planes.iter().flatten().count() < 2 {
            return;
        }
        let [_, [_, base], _] = bounds(points.iter().flatten().copied());
        let mut links = BTreeMap::<[[i32; 3]; 2], Vec<usize>>::new();
        for (face, &triangle) in points.iter().enumerate() {
            for edge in edges(triangle) {
                links.entry(edge).or_default().push(face);
            }
        }
        let mut visited = BTreeSet::new();
        let mut removed = BTreeSet::new();
        for (seed, candidate) in planes.iter().copied().enumerate() {
            let Some(plane) = candidate else { continue };
            if !visited.insert(seed) {
                continue;
            }
            let mut patch = BTreeSet::from([seed]);
            let mut pending = vec![seed];
            while let Some(face) = pending.pop() {
                for edge in edges(points[face]) {
                    for &other in &links[&edge] {
                        if !visited.contains(&other)
                            && planes[other].is_some()
                            && points[other]
                                .iter()
                                .all(|&point| distance(plane, point).abs() <= 2.5_f64)
                        {
                            let _newly_visited = visited.insert(other);
                            let _newly_joined = patch.insert(other);
                            pending.push(other);
                        }
                    }
                }
            }
            if patch.len() >= 2 && is_card(&patch, &points, &links, plane, base) {
                removed.extend(patch);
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
    let face_groups = stream.take(if face_skin { face_count } else { 0 })?;
    if !extended && face_flags {
        types = optional(stream.take(face_count)?);
    }
    let vertex_groups = stream
        .take(if vertex_skin { vertex_count } else { 0 })?
        .to_vec();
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
    let anchor_stream = if extended {
        stream
    } else {
        Reader::new(old_anchors)
    };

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
    for (face_index, &kind) in index_types.iter().enumerate() {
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
        if opacity < 255 && (!extended || info != 2) {
            faces.push(Face {
                indices,
                skin: face_groups.get(face_index).copied(),
                transparency: opacity,
                color: if !extended && texture.is_some() {
                    127
                } else {
                    color
                },
                texture,
                mapping: anchor_id,
                uv: None,
            });
        }
    }
    let mut mesh = Mesh {
        vertices,
        vertex_groups,
        faces,
    };
    uv::bake(&mut mesh, anchor_stream, map_types, anchor_count)?;
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_tilted_textured_card_but_keeps_a_supported_plane() {
        let face = |indices| Face {
            indices,
            color: 20287,
            skin: None,
            transparency: 0,
            texture: Some(8),
            mapping: None,
            uv: None,
        };
        let vertices: Vec<[i32; 3]> = vec![
            [64, -100, -32],
            [-64, -106, -32],
            [-64, -106, 32],
            [64, -100, 32],
            [-80, -160, 0],
            [-80, -40, 0],
            [80, 0, 0],
        ];
        let mut mesh = Mesh {
            vertices,
            vertex_groups: Vec::new(),
            faces: vec![
                face([0, 1, 2]),
                face([0, 2, 3]),
                face([2, 1, 4]),
                face([2, 1, 5]),
                face([4, 5, 6]),
            ],
        };
        let mut supported = mesh.clone();
        supported.faces.push(face([1, 0, 4]));
        supported.faces.push(face([3, 2, 5]));

        mesh.remove_underside_cards();
        supported.remove_underside_cards();

        assert_eq!(mesh.faces.len(), 3);
        assert_eq!(supported.faces.len(), 7);
    }

    #[test]
    fn underside_card_requires_overhang_and_an_open_boundary() {
        let face = |indices| Face {
            indices,
            color: 5408,
            skin: None,
            transparency: 0,
            texture: None,
            mapping: None,
            uv: None,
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
            vertex_groups: Vec::new(),
            vertices: vertices.clone(),
            faces: faces(),
        };
        open.remove_underside_cards();
        assert_eq!(open.faces.len(), 2);

        let mut supported = Mesh {
            vertex_groups: Vec::new(),
            vertices,
            faces: faces(),
        };
        supported.faces.push(face([3, 2, 6]));
        supported.remove_underside_cards();
        assert_eq!(supported.faces.len(), 5);
    }
}
