// SPDX-License-Identifier: AGPL-3.0-or-later
mod collision;
pub(crate) mod dmx;
/// Folder-based glTF preview serialization.
pub(crate) mod gltf;
pub(crate) mod vtf;
use crate::region::RegionMesh;
use anyhow::{anyhow, Context as _, Result};
use core::num::NonZeroUsize;
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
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
pub(crate) fn write(
    baked: &RegionMesh,
    root: &Path,
    namespace: &str,
    id: &str,
    max_triangles: NonZeroUsize,
) -> Result<()> {
    let source = root.join("source");
    let materials = root
        .join("game/materials/models/garryscape")
        .join(namespace)
        .join("regions")
        .join(id);
    let source_images = root.join("game/materials/garryscape").join(namespace);
    let preview = root.join("preview");
    for p in [&source, &materials, &source_images, &preview] {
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
    let props = collision::surface_props(baked)?;
    let (preview_textures, material_textures, source_textures) = write_native_materials(
        baked,
        &materials,
        &source_images,
        &preview,
        namespace,
        id,
        &props,
    )?;
    gltf::write(baked, &preview, id, &preview_textures, &material_textures)?;
    fs::write(
        preview.join("open_in_blender.py"),
        include_str!("../../tools/open_in_blender.py"),
    )?;
    let (models, water_bounds) = collision::write_models(
        baked,
        root,
        &format!("{namespace}/regions/{id}"),
        &props,
        max_triangles,
    )?;
    fs::write(
        root.join("manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema":7_i32,"region":id,"namespace":namespace,"triangles":baked.triangles.len(),"trianglesPerFloor":baked.plane_triangles,
            "tiles":baked.tiles,"uniqueImages":baked.unique_tiles,"atlasWidth":baked.width,"atlasHeight":baked.height,"textureCount":source_textures.len(),"sourceTextures":source_textures,"previewTextures":preview_textures,"collision":models.iter().any(collision::TerrainModel::is_solid),"padding":0_i32,"resizedImages":0_i32,
            "maxTriangles":max_triangles.get(),"materialCount":baked.materials.len(),"materials":baked.materials,"atlasImages":baked.atlas_images,
            "groundBlending":baked.blending,"regionMapping":baked.mapping,"underwaterTriangles":baked.underwater_triangles,
            "nativeSurfaceTriangles":baked.triangles.iter().filter(|t|!t.underwater).count(),
            "waterTriangles":baked.triangles.iter().filter(|t|t.water).count(),
            "sourceBounds":baked.bounds,"models":models,"waterBounds":water_bounds,
            "previewCameraLocal":[0.0_f64,0.0_f64,baked.bounds[1][2]+1200.],"previewPitch":89_i32,
        }))?,
    )?;
    println!("glTF: {}", preview.join(format!("{id}.gltf")).display());
    println!("Source inputs: {}", source.display());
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
    source_images: &Path,
    preview: &Path,
    namespace: &str,
    id: &str,
    props: &[String],
) -> Result<(Vec<String>, Vec<usize>, BTreeSet<String>)> {
    let mut textures = BTreeMap::new();
    let mut names = Vec::new();
    let mut source_textures = BTreeSet::new();
    let mut material_textures = Vec::new();
    for (index, (surface, prop)) in baked.materials.iter().zip(props).enumerate() {
        let [origin_x, origin_y, width, height] = surface.rect;
        let texture = if width == 0 {
            "_white".to_owned()
        } else {
            surface.texture.to_string()
        };
        let new_source_texture = source_textures.insert(texture.clone());
        let preview_binding = textures.entry(surface.rect);
        if new_source_texture || matches!(preview_binding, Entry::Vacant(_)) {
            let (pixels, dimensions) = if width == 0 {
                (vec![255; 4], [1, 1])
            } else {
                let mut pixels = Vec::with_capacity(width * height * 4);
                for row in origin_y..origin_y + height {
                    let start = (row * baked.width + origin_x) * 4;
                    pixels.extend_from_slice(&baked.pixels[start..start + width * 4]);
                }
                (pixels, [width, height])
            };
            if new_source_texture {
                vtf::write(
                    &pixels,
                    dimensions,
                    &source_images.join(format!("{texture}.vtf")),
                )?;
            }
            if let Entry::Vacant(entry) = preview_binding {
                let name = format!("{id}_tex_{index}");
                write_webp(
                    &pixels,
                    dimensions[0],
                    dimensions[1],
                    &preview.join(format!("{name}.webp")),
                )?;
                let _binding = entry.insert(names.len());
                names.push(name);
            }
        }
        material_textures.push(textures[&surface.rect]);
        let [red, green, blue, opacity] = surface.tint;
        let alpha = if surface.water {
            format!("\"$translucent\" \"1\"\n\"$alpha\" \"{opacity}\"\n")
        } else {
            String::new()
        };
        fs::write(
            materials.join(format!("{index}.vmt")),
            format!("\"VertexLitGeneric\"\n{{\n\"$basetexture\" \"garryscape/{namespace}/{texture}\"\n\"$surfaceprop\" \"{prop}\"\n\"$color2\" \"[{red} {green} {blue}]\"\n{alpha}}}\n"),
        )?;
    }
    Ok((names, material_textures, source_textures))
}
