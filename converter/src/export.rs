// SPDX-License-Identifier: AGPL-3.0-or-later
mod collision;
pub(crate) mod dmx;
mod physics;
pub(crate) mod scenery;
mod scenery_batch;
mod scenery_caps;
pub(crate) mod vtf;
mod water;
pub(crate) use self::collision::compiled_position;
use crate::{region::RegionMesh, textures::Texture};
use anyhow::{Context as _, Result};
use core::{
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::Path,
    process,
    rc::Rc,
};

/// Version of the reusable converter outputs and their manifest.
pub(crate) const OUTPUT_SCHEMA: u64 = 57;

/// Texture files validated or written during this build.
#[derive(Default)]
pub(crate) struct TextureWriter {
    /// Checksums keyed by native texture ID, with -1 for white and -2 for the palette.
    encoded: BTreeMap<i32, u32>,
    /// Whether the water shader's shared volume texture has been published.
    water_noise: bool,
}

impl TextureWriter {
    /// Check a previous region's shared texture, hashing each file once per build.
    pub(crate) fn verify(&mut self, name: &str, output: &Path, expected: u32) -> Result<bool> {
        let id = if name == "_white" {
            -1_i32
        } else {
            name.parse().context("Invalid texture ID")?
        };
        match self.encoded.entry(id) {
            Entry::Occupied(entry) => Ok(*entry.get() == expected),
            Entry::Vacant(entry) => {
                let bytes = match fs::read(output.join(format!("{name}.vtf"))) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
                    Err(error) => return Err(error.into()),
                };
                if crc32fast::hash(&bytes) != expected {
                    return Ok(false);
                }
                let _registered = entry.insert(expected);
                Ok(true)
            }
        }
    }

    /// Publish the shared scenery palette using the same encoding cache as native textures.
    fn write_palette(&mut self, shared: &Path, output: &Path) -> Result<()> {
        if let Entry::Vacant(entry) = self.encoded.entry(-2_i32) {
            let checksum = export_texture(&scenery::palette(), 256, "_palette", shared, output)?;
            let _registered = entry.insert(checksum);
        }
        Ok(())
    }

    /// Reuse a verified texture for every material that refers to it.
    fn write(
        &mut self,
        id: i32,
        name: &str,
        image: Option<&Texture>,
        shared: &Path,
        output: &Path,
    ) -> Result<u32> {
        match self.encoded.entry(id) {
            Entry::Occupied(entry) => Ok(*entry.get()),
            Entry::Vacant(entry) => {
                let (pixels, size): (&[u8], usize) = image.map_or((&[255_u8; 4], 1), |native| {
                    (native.pixels.as_flattened(), native.size)
                });
                let checksum = export_texture(pixels, size, name, shared, output)?;
                let _registered = entry.insert(checksum);
                Ok(checksum)
            }
        }
    }
}

/// Publish a complete image so previews never read a partially written shared texture.
fn publish_texture_file(path: &Path, bytes: &[u8]) -> Result<()> {
    static NEXT_FILE: AtomicUsize = AtomicUsize::new(0);
    let nonce = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
    let staged = path.with_extension(format!(
        "{}.{}.{nonce}.tmp",
        path.extension().unwrap_or_default().to_string_lossy(),
        process::id()
    ));
    let result = fs::write(&staged, bytes).and_then(|()| fs::rename(&staged, path));
    if result.is_err() {
        remove_generated_file(&staged)?;
    }
    result.context("Publishing a complete texture file")
}

/// Remove a generated file if it exists.
pub(crate) fn remove_generated_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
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
#[allow(
    clippy::too_many_arguments,
    reason = "export options and region paths are explicit"
)]
pub(crate) fn write(
    baked: &RegionMesh,
    root: &Path,
    namespace: &str,
    id: &str,
    max_triangles: NonZeroUsize,
    shared_images: &Path,
    scenery: &scenery::Export,
    world: &crate::world_data::RegionPreview,
    skip_collision: bool,
    terrain_only: bool,
    overrides: &BTreeMap<i32, String>,
    texture_writer: &mut TextureWriter,
) -> Result<()> {
    let namespace_root = root;
    let root = namespace_root.join("modelsrc/regions").join(id);
    let source = root.join("source");
    let materials = namespace_root
        .join("materials/models/garryscape")
        .join(namespace)
        .join("regions")
        .join(id);
    let source_images = namespace_root.join("materials/garryscape").join(namespace);
    for p in [source.as_path(), &materials, &source_images, shared_images] {
        fs::create_dir_all(p)?;
    }
    if !texture_writer.water_noise && baked.materials.iter().any(|surface| surface.water) {
        publish_texture_file(&source_images.join("_water_noise.vtf"), &water::texture()?)?;
        texture_writer.water_noise = true;
    }
    let props = collision::surface_props(baked, overrides);
    let material_ids: BTreeSet<_> = baked.triangles.iter().map(|face| face.material).collect();
    let textures = write_native_materials(
        &material_ids,
        baked,
        &materials,
        &source_images,
        shared_images,
        namespace,
        &props,
        skip_collision,
        texture_writer,
    )?;
    let (models, water_bounds, collision_counts) = collision::write_models(
        baked,
        &root,
        &format!("{namespace}/regions/{id}"),
        &props,
        max_triangles,
        skip_collision,
    )?;
    let water_volumes = if skip_collision || terrain_only {
        Vec::new()
    } else {
        water::volumes(baked)
    };
    fs::write(
        root.join("manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema":OUTPUT_SCHEMA,"region":id,"namespace":namespace,"triangles":baked.triangles.len(),"trianglesPerFloor":baked.plane_triangles,
            "tiles":baked.tiles,"textureCount":textures.len(),"sourceTextures":textures.keys().collect::<Vec<_>>(),"textureChecksums":textures,"collision":models.iter().any(collision::TerrainModel::is_solid),
            "maxTriangles":max_triangles.get(),"materialCount":baked.materials.len(),"materialIds":material_ids,"materials":baked.materials,
            "underwaterTriangles":baked.underwater_triangles,
            "nativeSurfaceTriangles":baked.triangles.iter().filter(|t|!t.underwater).count(),
            "waterTriangles":baked.triangles.iter().filter(|t|t.water).count(),
            "sourceBounds":baked.bounds,"models":models,"waterBounds":water_bounds,"waterVolumes":water_volumes,"collisionDmx":collision_counts,"skipCollision":skip_collision,"terrainOnly":terrain_only,"regionSize":4096. * baked.scale,
            "scenery":scenery,
            "world":world,
        }))?,
    )?;
    write_preview_launcher(&root)?;
    println!(
        "Blender preview: {}",
        root.join("open_in_blender.py").display()
    );
    println!("Source inputs: {}", source.display());
    Ok(())
}

/// Keep the requested coordinate as the preview origin when its terrain is absent.
pub(crate) fn write_empty_preview_anchor(root: &Path, namespace: &str, id: &str) -> Result<()> {
    fs::write(
        root.join("manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "schema": OUTPUT_SCHEMA,
            "namespace": namespace,
            "region": id,
            "models": [],
            "scenery": scenery::Export::default(),
        }))?,
    )?;
    write_preview_launcher(root)
}

/// Copy the Blender launcher alongside its preview manifest.
fn write_preview_launcher(root: &Path) -> Result<()> {
    fs::write(
        root.join("open_in_blender.py"),
        include_bytes!("../../tools/open_in_blender.py"),
    )?;
    Ok(())
}

/// Reuse verified texture encodings across regions in the same cache namespace.
fn export_texture(
    pixels: &[u8],
    size: usize,
    name: &str,
    shared_images: &Path,
    source_images: &Path,
) -> Result<u32> {
    let cache = shared_images.join(".encoded");
    fs::create_dir_all(&cache)?;
    let stamp = cache.join(format!("{name}.json"));
    let output_vtf = source_images.join(format!("{name}.vtf"));

    // Bump the schema when the VTF encoding changes.
    if let Ok(saved) = fs::read(&stamp) {
        if let Ok([schema, dimension, vtf_crc]) = serde_json::from_slice::<[u64; 3]>(&saved) {
            if schema == OUTPUT_SCHEMA && dimension == u64::try_from(size)? {
                if let Ok(vtf) = fs::read(&output_vtf) {
                    if vtf.ends_with(pixels) && u64::from(crc32fast::hash(&vtf)) == vtf_crc {
                        return Ok(u32::try_from(vtf_crc)?);
                    }
                }
            }
        }
    }

    let vtf = vtf::encode(pixels, [size, size]);
    let vtf_crc = crc32fast::hash(&vtf);
    publish_texture_file(&output_vtf, &vtf)?;
    publish_texture_file(
        &stamp,
        &serde_json::to_vec(&[OUTPUT_SCHEMA, u64::try_from(size)?, u64::from(vtf_crc)])?,
    )?;
    Ok(vtf_crc)
}

/// Write a material with tab indentation at every nesting level.
fn format_vmt(source: &str) -> String {
    let mut depth = 0_usize;
    let mut output = String::new();
    for line in source
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if line == "}" {
            depth = depth.saturating_sub(1);
        }
        output.push_str(&"\t".repeat(depth));
        output.push_str(line);
        output.push('\n');
        if line == "{" {
            depth = depth.saturating_add(1);
        }
    }
    output
}

/// Export repeating native-size textures and engine-lit materials.
#[allow(
    clippy::float_arithmetic,
    reason = "convert water UV and view distance to native units"
)]
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "native material paths and render bindings are explicit"
)]
fn write_native_materials(
    material_ids: &BTreeSet<usize>,
    baked: &RegionMesh,
    materials: &Path,
    source_images: &Path,
    shared_images: &Path,
    namespace: &str,
    props: &[&str],
    skip_collision: bool,
    texture_writer: &mut TextureWriter,
) -> Result<BTreeMap<String, u32>> {
    let mut textures = BTreeMap::new();
    for &index in material_ids {
        let surface = baked
            .materials
            .get(index)
            .context("Missing terrain material")?;
        let prop = props
            .get(index)
            .context("Missing terrain surface property")?;
        let image = baked.images.get(&surface.texture);
        let id = image.map_or(-1_i32, |_| surface.texture);
        let encoded = match textures.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let name = if id < 0_i32 {
                    "_white".to_owned()
                } else {
                    id.to_string()
                };
                let checksum = texture_writer.write(
                    id,
                    &name,
                    image.map(Rc::as_ref),
                    shared_images,
                    source_images,
                )?;
                entry.insert((name, checksum))
            }
        };
        let texture = &encoded.0;
        let [red, green, blue, opacity] = surface.tint;
        let color = if [red, green, blue].map(f32::to_bits) == [1_f32.to_bits(); 3] {
            String::new()
        } else {
            format!("\"$color2\" \"[{red} {green} {blue}]\"\n")
        };
        let surface_material = if surface.water || skip_collision {
            String::new()
        } else {
            format!("\"$surfaceprop\" \"{prop}\"\n")
        };
        let (suffix, blend) = if surface.water {
            (
                "_stock",
                format!("\"$translucent\" \"1\"\n\"$alpha\" \"{opacity}\"\n"),
            )
        } else {
            ("", String::new())
        };
        fs::write(
            materials.join(format!("{index}{suffix}.vmt")),
            format_vmt(&format!("\"VertexLitGeneric\"\n{{\n\"$basetexture\" \"garryscape/{namespace}/{texture}\"\n{surface_material}{color}{blend}}}\n")),
        )?;
        if let Some([fog_red, fog_green, fog_blue]) = surface.water_color {
            let uv_scale = surface.scale / 1024.;
            let distance_scale = 2. / baked.scale;
            let ripple = u8::from(surface.liquid == Some("water"));
            fs::write(
                materials.join(format!("{index}.vmt")),
                format_vmt(&format!(
                    r#""screenspace_general_8tex"
{{
"$basetexture" "garryscape/{namespace}/{texture}"
"$vertexshader" "garryscape_water_vs30"
"$pixshader" "garryscape_water_ps30"
"$vertextransform" "1"
"$vertexnormal" "1"
"$translucent" "1"
"$alphablend" "1"
"$alpha_blend" "1"
"$depthtest" "1"
"$cull" "1"
"$texture1" "_rt_ResolvedFullFrameDepth"
"$texture2" "garryscape/{namespace}/_water_noise"
"$linearread_texture1" "1"
"$linearread_basetexture" "1"
"$linearwrite" "1"
"$c0_x" "{fog_red}"
"$c0_y" "{fog_green}"
"$c0_z" "{fog_blue}"
"$c0_w" "{uv_scale}"
"$c1_y" "{distance_scale}"
"$c1_z" "{ripple}"
"$c2_x" "{red}"
"$c2_y" "{green}"
"$c2_z" "{blue}"
"Proxies"
{{
    "LinearRamp"
    {{
        "rate" "0.25"
        "initialValue" "0"
        "resultVar" "$c1_x"
    }}
}}
}}
"#
                )),
            )?;
        }
    }
    Ok(textures.into_values().collect())
}
