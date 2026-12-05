// SPDX-License-Identifier: AGPL-3.0-or-later
pub(crate) mod dmx;
/// Folder-based glTF preview serialization.
pub(crate) mod gltf;
pub(crate) mod vtf;
use crate::region::RegionMesh;
use anyhow::{anyhow, Context as _, Result};
use std::{
    collections::{btree_map::Entry, BTreeMap},
    fs,
    io::ErrorKind,
    path::Path,
};
use webp::{Encoder, WebPConfig};

/// Encode the original RGBA pixels using libwebp's maximum lossless settings.
fn write_webp(pixels: &[u8], width: usize, height: usize, path: &Path) -> Result<()> {
    let mut config = WebPConfig::new().map_err(|()| anyhow!("Could not initialize libwebp"))?;
    // Match libwebp's lossless preset 9 and preserve RGB under zero alpha.
    config.lossless = 1_i32;
    config.method = 6_i32;
    config.quality = 100.;
    config.exact = 1_i32;
    let encoder = Encoder::from_rgba(pixels, u32::try_from(width)?, u32::try_from(height)?);
    let atlas = encoder
        .encode_advanced(&config)
        .map_err(|error| anyhow!("Could not encode lossless WebP: {error:?}"))?;
    fs::write(path, &*atlas).context("Writing the preview texture")
}

/// Remove an old generated file if it exists.
fn remove_generated_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Clean up files generated under the previous nested Source layout.
fn remove_legacy_sources(source: &Path, namespace: &str, id: &str) -> Result<()> {
    let legacy = source.join(format!("garryscape/{namespace}/regions/{id}"));
    let entries = match fs::read_dir(&legacy) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let file = entry?;
        let filename = file.file_name();
        let name = filename.to_string_lossy();
        if matches!(name.as_ref(), "model.qc" | "compile.log")
            || name.starts_with("reference_") && name.ends_with(".dmx")
        {
            remove_generated_file(&file.path())?;
        }
    }
    for directory in legacy
        .ancestors()
        .take_while(|&directory| directory != source)
    {
        match fs::remove_dir(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Write terrain previews, Source inputs, materials and the build manifest.
#[allow(
    clippy::print_stdout,
    reason = "the CLI reports conversion results to stdout"
)]
#[allow(
    clippy::many_single_char_names,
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
    clippy::float_arithmetic,
    reason = "preserve native fixed-point truncation, bounded coordinate math and separate floating-point rounding"
)]
pub(crate) fn write(baked: &RegionMesh, root: &Path, namespace: &str, id: &str) -> Result<()> {
    let source = root.join("source");
    let materials = root
        .join("game/materials/models/garryscape")
        .join(namespace)
        .join("regions");
    let preview = root.join("preview");
    for p in [&source, &materials, &preview] {
        fs::create_dir_all(p)?;
    }
    remove_legacy_sources(&source, namespace, id)?;
    for obsolete in [
        preview.join(format!("{id}.png")),
        preview.join(format!("{id}.webp")),
        preview.join("ground_blending.json"),
        root.join("preview-atlas.png"),
        root.join("preview-encoding.json"),
        root.join("game/gameinfo.txt"),
        root.join("game/shaders/fxc/garryscape_terrain_vs30.vcs"),
        root.join("game/shaders/fxc/garryscape_terrain_ps30.vcs"),
        root.join("game/shaders/fxc/garryscape_terrain_debug_ps30.vcs"),
        root.join("../../shaders/hlsl_compile.exe"),
    ] {
        remove_generated_file(&obsolete)?;
    }
    remove_generated_file(&materials.join(format!("{id}.vtf")))?;
    let (source_textures, material_textures) =
        write_native_materials(baked, &materials, &preview, namespace, id)?;
    gltf::write(baked, &preview, id, &source_textures, &material_textures)?;
    fs::write(
        preview.join("open_in_blender.py"),
        include_str!("../../tools/open_in_blender.py"),
    )?;
    dmx::write(baked, &source, namespace, id)?;
    fs::write(
        root.join("manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema":5_i32,"region":id,"namespace":namespace,"triangles":baked.triangles.len(),"trianglesPerFloor":baked.plane_triangles,
            "tiles":baked.tiles,"uniqueImages":baked.unique_tiles,"atlasWidth":baked.width,"atlasHeight":baked.height,"textureCount":source_textures.len(),"sourceTextures":source_textures,"collision":false,"padding":0_i32,"resizedImages":0_i32,
            "materialCount":baked.materials.len(),"materials":baked.materials,"atlasImages":baked.atlas_images,
            "groundBlending":baked.blending,"regionMapping":baked.mapping,"underwaterTriangles":baked.underwater_triangles,
            "nativeSurfaceTriangles":baked.triangles.iter().filter(|t|!t.underwater).count(),
            "waterTriangles":baked.triangles.iter().filter(|t|t.water).count(),
            "sourceBounds":baked.bounds,"model":format!("models/garryscape/{namespace}/regions/{id}.mdl"),
            "previewCameraLocal":[0.0_f64,0.0_f64,baked.bounds[1][2]+1200.],"previewPitch":89_i32,
        }))?,
    )?;
    println!("glTF: {}", preview.join(format!("{id}.gltf")).display());
    println!("QC: {}", source.join("model.qc").display());
    Ok(())
}

/// Export repeating native-size textures and engine-lit materials.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "atlas rectangles index the validated RGBA pixel buffer"
)]
fn write_native_materials(
    baked: &RegionMesh,
    materials: &Path,
    preview: &Path,
    namespace: &str,
    id: &str,
) -> Result<(Vec<String>, Vec<usize>)> {
    let mut textures = BTreeMap::new();
    let mut names = Vec::new();
    let mut material_textures = Vec::new();
    for (index, surface) in baked.materials.iter().enumerate() {
        let [origin_x, origin_y, width, height] = surface.rect;
        let binding = match textures.entry(surface.rect) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let name = format!("{id}_tex_{index}");
                let path = materials.join(format!("{name}.vtf"));
                if width == 0 {
                    vtf::write(&[255; 4], [1, 1], &path)?;
                    write_webp(&[255; 4], 1, 1, &preview.join(format!("{name}.webp")))?;
                } else {
                    let mut pixels = Vec::with_capacity(width * height * 4);
                    for row in origin_y..origin_y + height {
                        let start = (row * baked.width + origin_x) * 4;
                        pixels.extend_from_slice(&baked.pixels[start..start + width * 4]);
                    }
                    vtf::write(&pixels, [width, height], &path)?;
                    write_webp(
                        &pixels,
                        width,
                        height,
                        &preview.join(format!("{name}.webp")),
                    )?;
                }
                let binding_index = names.len();
                names.push(name);
                entry.insert(binding_index)
            }
        };
        material_textures.push(*binding);
        let texture = &names[*binding];
        let [red, green, blue, opacity] = surface.tint;
        let alpha = if surface.water {
            format!("\"$translucent\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
        } else {
            String::new()
        };
        fs::write(
            materials.join(format!("{id}_{index}.vmt")),
            format!("\"VertexLitGeneric\"\n{{\n\"$basetexture\" \"models/garryscape/{namespace}/regions/{texture}\"\n\"$color2\" \"[{red} {green} {blue}]\"\n{alpha}}}\n"),
        )?;
    }
    Ok((names, material_textures))
}
