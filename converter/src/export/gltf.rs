// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::region::RegionMesh;
use anyhow::{Context as _, Result};
use serde_json::{json, Value};
use std::{fs, path::Path};
/// Align a binary glTF buffer to a four-byte boundary.
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
fn pad(v: &mut Vec<u8>, byte: u8) {
    while !v.len().is_multiple_of(4) {
        v.push(byte);
    }
}
/// Append binary data and its buffer-view descriptor.
#[allow(
    clippy::indexing_slicing,
    reason = "indices follow validated native tables and allocated image dimensions"
)]
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
#[allow(
    clippy::shadow_reuse,
    reason = "local rebinding records successive numeric representations"
)]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "preserve native fixed-point truncation, bounded coordinate math and separate floating-point rounding"
)]
fn view(bin: &mut Vec<u8>, views: &mut Vec<Value>, data: &[u8], target: Option<u32>) -> usize {
    pad(bin, 0);
    let offset = bin.len();
    bin.extend_from_slice(data);
    let mut v = json!({"buffer":0_i32,"byteOffset":offset,"byteLength":data.len()});
    if let Some(target) = target {
        v["target"] = json!(target);
    }
    views.push(v);
    views.len() - 1
}
/// Encode float components as little-endian glTF bytes.
#[allow(
    clippy::little_endian_bytes,
    reason = "the output file format specifies little-endian byte order"
)]
fn floats(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}
/// Write the glTF preview, binary buffer and lossless WebP reference.
#[allow(
    clippy::too_many_lines,
    reason = "keep native opcode dispatch and ordered conversion stages together"
)]
#[allow(
    clippy::little_endian_bytes,
    reason = "the output file format specifies little-endian byte order"
)]
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::float_arithmetic,
    clippy::suboptimal_flops,
    reason = "preserve native fixed-point truncation, bounded coordinate math and separate floating-point rounding"
)]
pub(crate) fn write(
    baked: &RegionMesh,
    path: &Path,
    id: &str,
    texture_names: &[String],
    material_textures: &[usize],
) -> Result<()> {
    let mut bin = vec![];
    let mut views = vec![];
    let vertices = baked
        .triangles
        .iter()
        .flat_map(|t| t.vertices)
        .collect::<Vec<_>>();
    // Source uses inches and Z up; glTF uses metres and Y up. Proper rotation,
    // without reflection, preserves winding and backface culling.
    let position = view(
        &mut bin,
        &mut views,
        &floats(
            vertices
                .iter()
                .flat_map(|v| [v.pos[0] * 0.0254, v.pos[2] * 0.0254, -v.pos[1] * 0.0254]),
        ),
        Some(34962),
    );
    let normal = view(
        &mut bin,
        &mut views,
        &floats(
            vertices
                .iter()
                .flat_map(|v| [v.normal[0], v.normal[2], -v.normal[1]]),
        ),
        Some(34962),
    );
    let uv = view(
        &mut bin,
        &mut views,
        &floats(vertices.iter().flat_map(|v| v.uv)),
        Some(34962),
    );
    let min = [
        baked.bounds[0][0] * 0.0254,
        baked.bounds[0][2] * 0.0254,
        -baked.bounds[1][1] * 0.0254,
    ];
    let max = [
        baked.bounds[1][0] * 0.0254,
        baked.bounds[1][2] * 0.0254,
        -baked.bounds[0][1] * 0.0254,
    ];
    let mut accessors = vec![
        json!({"bufferView":position,"componentType":5_126_i32,"count":vertices.len(),"type":"VEC3","min":min,"max":max}),
        json!({"bufferView":normal,"componentType":5_126_i32,"count":vertices.len(),"type":"VEC3"}),
        json!({"bufferView":uv,"componentType":5_126_i32,"count":vertices.len(),"type":"VEC2"}),
    ];
    let mut material_indices = vec![Vec::new(); baked.materials.len()];
    for (index, triangle) in baked.triangles.iter().enumerate() {
        let first = index as u32 * 3;
        material_indices
            .get_mut(triangle.material)
            .context("Triangle refers to a missing material")?
            .extend([first, first + 1, first + 2]);
    }
    let mut primitives = vec![];
    let mut materials = vec![];
    for (material, ((surface, &binding), indices)) in baked
        .materials
        .iter()
        .zip(material_textures)
        .zip(material_indices)
        .enumerate()
    {
        let water = surface.water;
        if indices.is_empty() {
            continue;
        }
        let data = indices
            .iter()
            .flat_map(|i| i.to_le_bytes())
            .collect::<Vec<_>>();
        let index = view(&mut bin, &mut views, &data, Some(34963));
        let accessor = accessors.len();
        accessors.push(
            json!({"bufferView":index,"componentType":5_125_i32,"count":indices.len(),"type":"SCALAR"}),
        );
        let [red, green, blue, opacity] = surface.tint;
        let tint = [red, green, blue, if water { opacity } else { 1. }];
        let pbr = json!({"baseColorTexture":{"index":binding},"baseColorFactor":tint,"metallicFactor":0_i32,"roughnessFactor":1_i32});
        materials.push(json!({"name":format!("{id}_{material}"),"pbrMetallicRoughness":pbr,"alphaMode":if water {"BLEND"}else{"OPAQUE"},"doubleSided":false,"extensions":{"KHR_materials_specular":{"specularFactor":0_i32}}}));
        primitives.push(json!({"attributes":{"POSITION":0_i32,"NORMAL":1_i32,"TEXCOORD_0":2_i32},"indices":accessor,"material":materials.len() - 1,"mode":4_i32}));
    }
    pad(&mut bin, 0);
    fs::create_dir_all(path)?;
    let buffer_name = format!("{id}.bin");
    let images = texture_names
        .iter()
        .map(|name| json!({"uri":format!("../../../materialsrc/{name}.webp")}))
        .collect::<Vec<_>>();
    let textures = (0..images.len())
        .map(|source| json!({"sampler":0_i32,"extensions":{"EXT_texture_webp":{"source":source}}}))
        .collect::<Vec<_>>();
    let document = json!({"asset":{"version":"2.0","generator":"Garryscape offline converter"},"scene":0_i32,"scenes":[{"nodes":[0_i32]}],"nodes":[{"name":"terrain","mesh":0_i32}],"meshes":[{"name":"region","primitives":primitives}],"materials":materials,"extensionsUsed":["EXT_texture_webp","KHR_materials_specular"],"extensionsRequired":["EXT_texture_webp"],"textures":textures,"samplers":[{"magFilter":9_729_i32,"minFilter":9_987_i32,"wrapS":10_497_i32,"wrapT":10_497_i32}],"images":images,"buffers":[{"uri":buffer_name,"byteLength":bin.len()}],"bufferViews":views,"accessors":accessors});
    fs::write(path.join(&buffer_name), bin)?;
    fs::write(
        path.join(format!("{id}.gltf")),
        serde_json::to_vec_pretty(&document)?,
    )?;
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "test fixtures use exact values, fixed indexes and panic on unexpected failures"
)]
mod tests {
    use super::*;
    use crate::region::{Triangle, Vertex};
    #[test]
    #[allow(
        clippy::absolute_paths,
        reason = "qualified names identify the format or IO operation directly"
    )]
    fn preview_uses_external_repeating_webp() {
        let positions = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]];
        let vertices = positions.map(|pos| Vertex {
            pos,
            normal: [0., 0., 1.],
            uv: [0., 0.],
        });
        let baked = RegionMesh {
            scale: 1.,
            triangles: vec![Triangle {
                vertices,
                water: false,
                material: 0,
                underwater: false,
                overhead: false,
            }],
            images: std::collections::BTreeMap::new(),
            materials: vec![crate::region::Surface {
                tint: [1.; 4],
                texture: 0,
                water: false,
                water_color: None,
                scale: 128.,
            }],
            underwater_triangles: 0,
            tiles: 1,
            bounds: [[0., 0., 0.], [1., 1., 0.]],
            plane_triangles: [1, 0, 0, 0],
        };
        let root = std::env::temp_dir().join(format!(
            "garryscape-gltf-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let directory = root.join("namespace/regions/fixture/preview");
        write(&baked, &directory, "fixture", &["123".into()], &[0]).unwrap();
        let shared = root.join("namespace/materialsrc");
        fs::create_dir_all(&shared).unwrap();
        let texture = shared.join("123.webp");
        let pixels = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 10, 20, 30, 0,
        ];
        let checksum = crate::export::write_webp(&pixels, 2, 2, &texture).unwrap();
        let encoded = fs::read(texture).unwrap();
        assert_eq!(checksum, crc32fast::hash(&encoded));
        let decoded = webp::Decoder::new(&encoded).decode().unwrap();
        assert_eq!(&*decoded, pixels.as_slice());
        let document: Value =
            serde_json::from_slice(&fs::read(directory.join("fixture.gltf")).unwrap()).unwrap();
        assert_eq!(
            document["images"][0]["uri"],
            "../../../materialsrc/123.webp"
        );
        assert_eq!(document["extensionsRequired"][0], "EXT_texture_webp");
        assert_eq!(
            document["textures"][0]["extensions"]["EXT_texture_webp"]["source"],
            0_i32
        );
        assert!(document["textures"][0].get("source").is_none());
        assert_eq!(document["buffers"][0]["uri"], "fixture.bin");
        assert!(document["images"][0].get("bufferView").is_none());
        assert_eq!(
            fs::metadata(directory.join("fixture.bin")).unwrap().len(),
            document["buffers"][0]["byteLength"].as_u64().unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }
}
