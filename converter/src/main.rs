// SPDX-License-Identifier: AGPL-3.0-or-later
//! Offline revision-530 terrain conversion and Source build preparation.
// Feature gates are necessary to check all nightly opt-in lints. These two
// diagnostics prohibit the very gates that activate those requested checks.
#![allow(
    unstable_features,
    internal_features,
    reason = "enable nightly lint checks"
)]
// Feature gates needed to activate the nightly-only compiler lint checks.
#![feature(
    link_llvm_intrinsics,
    marked_unchecked_type_aliases,
    multiple_supertrait_upcastable,
    must_not_suspend,
    non_exhaustive_omitted_patterns_lint,
    strict_provenance_lints,
    supertrait_item_shadowing,
    unqualified_local_imports
)]
/// Bounds-checked native cache primitive reader.
mod animation;
/// Bounds-checked native cache reads.
mod binary;
mod cache;
/// Offline preview and Source asset serializers.
mod export;
mod model;
mod region;
mod scenery;
mod terrain;
mod textures;
mod world_data;
mod xtea;

use anyhow::{bail, ensure, Context as _, Result};
use core::num::NonZeroUsize;
use std::io::ErrorKind;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
/// Command-line usage and supported options.
const HELP:&str="Garryscape offline converter\n\n  garryscape-convert regions <x> <y> [--cache PATH] [--output PATH] [--xtea-keys PATH]\n      [--world-config PATH] [--scale 0.68] [--name 2009scape] [--max-triangles 10316]\n      [--distance 0] [--terrain-only] [--skip-collision] [--rebuild]\n  garryscape-convert inspect-cache <native-cache-directory>\n\n--terrain-only skips scenery and Waterleveler volumes. An empty --name uses the revision number (530).";
#[allow(
    clippy::print_stderr,
    reason = "the CLI reports errors and decoding progress to stderr"
)]
#[allow(
    clippy::absolute_paths,
    reason = "qualified names identify the format or IO operation directly"
)]
fn main() {
    if let Err(error) = run() {
        eprintln!("ERROR: {error:#}");
        std::process::exit(1);
    }
}
/// Enforce the requested decimal scale range before converting to mesh precision.
#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "bounds are checked in double precision before emitting f32 mesh positions"
)]
fn parse_scale(value: &str) -> Result<f32> {
    let scale = value.parse::<f64>().context("Invalid scale")?;
    ensure!(
        (0.68_f64..=0.8_f64).contains(&scale),
        "Scale must be from 0.68 to 0.8 inclusive"
    );
    Ok(scale as f32)
}

/// Parse arguments and run a cached or fresh terrain conversion.
#[allow(
    clippy::too_many_lines,
    reason = "keep native opcode dispatch and ordered conversion stages together"
)]
#[allow(
    clippy::print_stdout,
    reason = "the CLI reports conversion results to stdout"
)]
#[allow(
    clippy::print_stderr,
    reason = "the CLI reports errors and decoding progress to stderr"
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
    clippy::shadow_reuse,
    reason = "local rebinding records successive numeric representations"
)]
fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next();
    if matches!(command.as_deref(), None | Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    if command.as_deref() == Some("inspect-cache") {
        let root = args.next().context("Native cache directory required")?;
        ensure!(args.next().is_none(), "Unexpected inspect-cache argument");
        let mut cache = cache::Cache::new(Path::new(&root))?;
        let region = terrain::load(&mut cache, 50, 50)?;
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"mapGroups":cache.index(5)?.len(),"lumbridgeFound":region.is_some(),"underwaterFound":region.as_ref().is_some_and(|r|r.underwater.is_some()),"verifiedGroups":cache.verified})
            )?
        );
        return Ok(());
    }
    ensure!(
        command.as_deref() == Some("regions"),
        "Expected the regions or inspect-cache command.\n{HELP}"
    );
    let x: u8 = args
        .next()
        .context("Region X is required")?
        .parse()
        .context("Region X must be 0..255")?;
    let y: u8 = args
        .next()
        .context("Region Y is required")?
        .parse()
        .context("Region Y must be 0..255")?;
    let profile = std::env::var_os("UserProfile").or_else(|| std::env::var_os("USERPROFILE"));
    let mut cache_path = profile.map(|p| PathBuf::from(p).join("2009scape/cache/runescape"));
    let mut output = PathBuf::from("output");
    let mut xtea_keys: Option<PathBuf> = None;
    let mut world_config: Option<PathBuf> = None;
    let mut scale = 0.68_f32;
    let mut max_triangles = export::dmx::MAX_TRIANGLES;
    let mut name = "2009scape".to_owned();
    let mut rebuild = false;
    let mut skip_collision = false;
    let mut terrain_only = false;
    let mut preview_model = None;
    let mut distance = 0_u8;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rebuild" => {
                rebuild = true;
                continue;
            }
            "--skip-collision" => {
                skip_collision = true;
                continue;
            }
            "--terrain-only" => {
                terrain_only = true;
                continue;
            }
            _ => {}
        }
        let value = args
            .next()
            .with_context(|| format!("{arg} requires a value"))?;
        match arg.as_str() {
            "--cache" => cache_path = Some(value.into()),
            "--output" => output = value.into(),
            "--xtea-keys" => xtea_keys = Some(value.into()),
            "--world-config" => world_config = Some(value.into()),
            "--scale" => scale = parse_scale(&value)?,
            "--name" => name = value,
            "--preview-model" => preview_model = Some(value),
            "--distance" => {
                distance = value
                    .parse()
                    .context("Distance must be an integer from 0 to 255")?;
            }
            "--max-triangles" => {
                let minimum = export::dmx::MIN_TRIANGLES;
                let maximum = export::dmx::MAX_TRIANGLES.get();
                let error =
                    || format!("Max triangles must be an integer from {minimum} to {maximum}");
                max_triangles = value.parse().with_context(error)?;
                ensure!(
                    (minimum..=maximum).contains(&max_triangles.get()),
                    "{}",
                    error()
                );
            }
            _ => bail!("Unknown argument {arg}"),
        }
    }
    if name.is_empty() {
        name = "530".into();
    }
    ensure!(
        name.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-'),
        "Name must contain only lowercase ASCII letters, digits, '-' or '_'"
    );
    let cache_path = cache_path.context("Set --cache or the UserProfile environment variable")?;
    let mut cache=cache::Cache::new(&cache_path).context("2009Scape cache not found; supply your revision-530 cache with --cache. No cache is downloaded.")?;
    ensure!(
        distance == 0 || preview_model.is_none(),
        "--preview-model requires --distance 0"
    );
    ensure!(
        !terrain_only || preview_model.is_none(),
        "--terrain-only cannot be used with --preview-model"
    );
    let namespace_root = output.join(&name);
    let model_fingerprint = fingerprint(&cache_path, scale, max_triangles, &name, skip_collision)?;
    let server_data = if terrain_only {
        world_data::WorldData::default()
    } else {
        world_config
            .as_deref()
            .map(world_data::WorldData::load)
            .transpose()?
            .unwrap_or_default()
    };
    let conversion = Conversion {
        cache_path: &cache_path,
        xtea_keys: xtea_keys.as_deref(),
        namespace_root: &namespace_root,
        name: &name,
        max_triangles,
        scale,
        skip_collision,
        terrain_only,
        rebuild,
        preview_model: preview_model.as_deref(),
        model_fingerprint,
        server_data: &server_data,
    };
    let mut shared = SharedConversion::new()?;
    let mut regions = Vec::new();
    for region in preview_regions(x, y, distance, scale)? {
        let (east, north) = region.coordinates;
        if terrain::named_group(&mut cache, &format!("m{east}_{north}"))?.is_none() {
            eprintln!("Warning: region {east}/{north} is absent from cache; skipping");
            continue;
        }
        convert_region(&mut cache, &conversion, &mut shared, east, north)
            .with_context(|| format!("Converting region {east}/{north}"))?;
        regions.push(region);
    }
    let id = format!("{x}_{y}");
    let build = namespace_root.join("modelsrc/regions").join(&id);
    let preview = build.join("preview_regions.json");
    if distance == 0 && !regions.is_empty() {
        match fs::remove_file(preview) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    } else {
        fs::create_dir_all(&build)?;
        if regions
            .first()
            .is_none_or(|region| region.coordinates != (x, y))
        {
            export::write_empty_preview_anchor(&build, &name, &id)?;
        }
        fs::write(preview, serde_json::to_vec_pretty(&regions)?)?;
    }
    Ok(())
}

/// Decoded and encoded data reused by regions in this conversion.
struct SharedConversion {
    /// Decoded neighborhoods retained across neighboring builds.
    terrain: terrain::TerrainCache,
    /// Native underlay and overlay definitions.
    floors: Option<cache::Tracked<region::Floors>>,
    /// Native texture definitions and their generated images.
    textures: Option<cache::Tracked<textures::Textures>>,
    /// Validated texture surface properties.
    overrides: BTreeMap<i32, String>,
    /// Textures already verified or encoded in this output namespace.
    images: export::TextureWriter,
}

impl SharedConversion {
    /// Initialize the region-independent settings.
    fn new() -> Result<Self> {
        Ok(Self {
            terrain: terrain::TerrainCache::default(),
            floors: None,
            textures: None,
            overrides: region::texture_overrides()?,
            images: export::TextureWriter::default(),
        })
    }
}

/// A region and its translation from the preview anchor in Source units.
#[derive(serde::Serialize)]
struct PreviewRegion {
    /// Native map coordinates.
    #[serde(skip)]
    coordinates: (u8, u8),
    /// Region directory name.
    id: String,
    /// Source X and Y translations from the center region.
    offset: [f32; 2],
}

/// Enumerate the requested square, keeping its anchor first.
#[allow(
    clippy::min_ident_chars,
    clippy::float_arithmetic,
    clippy::arithmetic_side_effects,
    reason = "convert bounded relative region coordinates to Source units"
)]
fn preview_regions(x: u8, y: u8, distance: u8, scale: f32) -> Result<Vec<PreviewRegion>> {
    let radius = i16::from(distance);
    let width = 4096. * scale;
    let entry = |east: i16, north: i16| -> Result<PreviewRegion> {
        let region_x = u8::try_from(i16::from(x) + east)
            .context("Preview distance would extend region X outside 0..255")?;
        let region_y = u8::try_from(i16::from(y) + north)
            .context("Preview distance would extend region Y outside 0..255")?;
        let [source_x, source_y, _] =
            export::compiled_position([f32::from(east) * width, f32::from(north) * width, 0.]);
        Ok(PreviewRegion {
            coordinates: (region_x, region_y),
            id: format!("{region_x}_{region_y}"),
            offset: [source_x, source_y],
        })
    };
    let mut regions = vec![entry(0, 0)?];
    for east in -radius..=radius {
        for north in -radius..=radius {
            if (east, north) != (0, 0) {
                regions.push(entry(east, north)?);
            }
        }
    }
    Ok(regions)
}

/// Options shared across the separate exports of one preview.
struct Conversion<'paths> {
    /// Directory containing the native cache.
    cache_path: &'paths Path,
    /// Optional external landscape keys.
    xtea_keys: Option<&'paths Path>,
    /// Shared model and texture output directory.
    namespace_root: &'paths Path,
    /// Namespace used in Source asset paths.
    name: &'paths str,
    /// `StudioMDL` input budget per body.
    max_triangles: NonZeroUsize,
    /// Conversion scale shared across the preview.
    scale: f32,
    /// Export visuals without movement or physics data.
    skip_collision: bool,
    /// Export terrain geometry without scenery or Waterleveler volumes.
    terrain_only: bool,
    /// Regenerate the source of each requested region.
    rebuild: bool,
    /// Optional selection for single-model previews.
    preview_model: Option<&'paths str>,
    /// Inputs shared by reusable scenery and region outputs.
    model_fingerprint: u32,
    /// Optional installed 2009Scape music zones and spawn locations.
    server_data: &'paths world_data::WorldData,
}

/// Convert a single region with its own source and cache marker.
#[allow(
    clippy::too_many_lines,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::min_ident_chars,
    reason = "keep per-region cache and export stages together"
)]
fn convert_region(
    cache: &mut cache::Cache,
    conversion: &Conversion<'_>,
    shared: &mut SharedConversion,
    x: u8,
    y: u8,
) -> Result<()> {
    let Conversion {
        cache_path,
        xtea_keys,
        namespace_root,
        name,
        max_triangles,
        scale,
        skip_collision,
        terrain_only,
        rebuild,
        preview_model,
        model_fingerprint,
        server_data,
    } = *conversion;
    cache.verified.clear();
    let scenery_data = if terrain_only {
        None
    } else {
        Some(scenery::read_landscape(cache, cache_path, xtea_keys, x, y)?)
    };
    let id = format!("{x}_{y}");
    let build = namespace_root.join("modelsrc/regions").join(&id);
    let legacy_regions = namespace_root.join("regions");
    let legacy = legacy_regions.join(&id);
    if !build.exists() && legacy.is_dir() {
        fs::create_dir_all(namespace_root.join("modelsrc/regions"))?;
        match fs::rename(&legacy, &build) {
            Ok(()) => match fs::remove_dir(legacy_regions) {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound
                    ) => {}
                Err(error) => return Err(error.into()),
            },
            Err(_) if build.is_dir() && !legacy.exists() => {}
            Err(error) => return Err(error.into()),
        }
    }
    let shared_images = namespace_root.join("materialsrc");
    fs::create_dir_all(&build)?;
    let mut region_hash = crc32fast::Hasher::new_with_initial(model_fingerprint);
    region_hash.update(&[x, y, u8::from(terrain_only)]);
    region_hash.update(server_data.checksum().to_string().as_bytes());
    if let Some(selection) = preview_model {
        region_hash.update(selection.as_bytes());
    }
    let fingerprint = region_hash.finalize();
    let marker = build.join("complete.json");
    if !rebuild {
        if let Ok(bytes) = fs::read(&marker) {
            if let Ok(saved) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if saved.get("schema").and_then(serde_json::Value::as_u64)
                    == Some(export::OUTPUT_SCHEMA)
                    && saved.get("version").and_then(serde_json::Value::as_str)
                        == Some(env!("CARGO_PKG_VERSION"))
                    && saved.get("fingerprint").and_then(serde_json::Value::as_u64)
                        == Some(u64::from(fingerprint))
                    && outputs_present(&build, name, &id, namespace_root, &mut shared.images)?
                {
                    println!("Using converted region {x}/{y}: {}", build.display());
                    return Ok(());
                }
            }
        }
    }
    if marker.exists() {
        fs::remove_file(&marker)?;
    }
    eprintln!("Decoding 2009Scape region {x}/{y}; scale {scale}");
    let world = terrain::World::load(cache, &mut shared.terrain, i32::from(x), i32::from(y))?;
    if shared.floors.is_none() {
        shared.floors = Some(cache.track(region::Floors::load)?);
    }
    if shared.textures.is_none() {
        shared.textures = Some(cache.track(textures::Textures::new)?);
    }
    let floors = shared
        .floors
        .as_ref()
        .context("Missing floor definitions")?
        .get(cache);
    let textures = shared
        .textures
        .as_mut()
        .context("Missing texture definitions")?
        .get_mut(cache);
    let baked = region::build(cache, &world, scale, floors, textures, &shared.overrides)?;
    let (scenery, ambience) = if let Some(landscape) = scenery_data {
        let scene = scenery::load(cache, &world, scale, landscape)?;
        let scenery = export::scenery::write(
            cache,
            namespace_root,
            name,
            &id,
            &shared_images,
            model_fingerprint,
            scale,
            max_triangles,
            skip_collision,
            preview_model,
            scene.placements,
            textures,
            &shared.overrides,
            &mut shared.images,
        )?;
        (scenery, scene.ambience)
    } else {
        (export::scenery::Export::default(), Vec::new())
    };
    let preview = server_data.region(&world, scale, ambience);
    export::write(
        &baked,
        namespace_root,
        name,
        &id,
        max_triangles,
        &shared_images,
        &scenery,
        &preview,
        skip_collision,
        terrain_only,
        &shared.overrides,
        &mut shared.images,
    )?;
    fs::write(
        build.join("cache-crcs.json"),
        serde_json::to_vec_pretty(&cache.verified)?,
    )?;
    fs::write(
        &marker,
        serde_json::to_vec_pretty(
            &serde_json::json!({"schema":export::OUTPUT_SCHEMA,"fingerprint":fingerprint,"version":env!("CARGO_PKG_VERSION"),"scale":scale,"revision":530_i32,"cacheGroupsVerified":cache.verified.len()}),
        )?,
    )?;
    println!(
        "Exported terrain {x}/{y}: {} terrain triangles",
        baked.triangles.len()
    );
    Ok(())
}
/// Check every required preview and Source output before reusing a build.
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
#[allow(
    clippy::too_many_lines,
    reason = "validate all reusable output paths together"
)]
#[allow(
    clippy::cognitive_complexity,
    reason = "validate all reusable output paths together"
)]
fn outputs_present(
    build: &Path,
    name: &str,
    id: &str,
    namespace_root: &Path,
    images: &mut export::TextureWriter,
) -> Result<bool> {
    let Ok(launcher) = fs::read(build.join("open_in_blender.py")) else {
        return Ok(false);
    };
    if launcher != include_bytes!("../../tools/open_in_blender.py")
        || !build.join("manifest.json").is_file()
    {
        return Ok(false);
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(build.join("manifest.json"))?)?;
    if manifest.get("schema").and_then(serde_json::Value::as_u64) != Some(export::OUTPUT_SCHEMA)
        || !texture_files_current(
            &manifest,
            &namespace_root.join(format!("materials/garryscape/{name}")),
            images,
        )?
    {
        return Ok(false);
    }
    if !manifest
        .get("waterBounds")
        .is_none_or(serde_json::Value::is_null)
        && !namespace_root
            .join(format!("materials/garryscape/{name}/_water_noise.vtf"))
            .is_file()
    {
        return Ok(false);
    }
    let Some(materials) = manifest
        .get("materials")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(false);
    };
    let material_directory =
        namespace_root.join(format!("materials/models/garryscape/{name}/regions/{id}"));
    let Some(material_ids) = manifest
        .get("materialIds")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(false);
    };
    for material_id in material_ids {
        let index = usize::try_from(material_id.as_u64().context("Invalid material ID")?)?;
        let Some(material) = materials.get(index) else {
            return Ok(false);
        };
        if !material_directory.join(format!("{index}.vmt")).is_file()
            || (material.get("water").and_then(serde_json::Value::as_bool) == Some(true)
                && !material_directory
                    .join(format!("{index}_stock.vmt"))
                    .is_file())
        {
            return Ok(false);
        }
    }
    let Some(models) = manifest.get("models").and_then(serde_json::Value::as_array) else {
        return Ok(false);
    };
    let Some(scenery) = manifest.get("scenery") else {
        return Ok(false);
    };
    let Some(scenery_models) = scenery.get("models").and_then(serde_json::Value::as_array) else {
        return Ok(false);
    };
    for (field, base, suffix) in [
        ("materials", namespace_root.to_owned(), ""),
        (
            "textures",
            namespace_root.join(format!("materials/garryscape/{name}")),
            ".vtf",
        ),
    ] {
        let Some(assets) = scenery.get(field).and_then(serde_json::Value::as_array) else {
            return Ok(false);
        };
        for asset in assets {
            let path = asset.as_str().context("Invalid scenery asset path")?;
            if !base.join(format!("{path}{suffix}")).is_file() {
                return Ok(false);
            }
        }
    }
    if models.is_empty() {
        return Ok(false);
    }
    for model in models.iter().chain(scenery_models) {
        if let Some(catalog) = model
            .get("materialCatalog")
            .and_then(serde_json::Value::as_str)
        {
            if !namespace_root.join(catalog).is_file() {
                return Ok(false);
            }
        }
        let prop = model
            .get("surfaceProp")
            .and_then(serde_json::Value::as_str)
            .context("Invalid model surface property")?;
        let source = model
            .get("source")
            .and_then(serde_json::Value::as_str)
            .map_or_else(
                || build.join("source").join(prop),
                |location| namespace_root.join(location),
            );
        if model.get("batchOnly").and_then(serde_json::Value::as_bool) == Some(true) {
            if !source.join("asset.json").is_file()
                || (prop != "none" && !source.join(export::scenery::BATCH_GEOMETRY_FILE).is_file())
            {
                return Ok(false);
            }
            continue;
        }
        let solid = model.get("solid").and_then(serde_json::Value::as_bool) == Some(true);
        if solid != source.join("collision.dmx").is_file() {
            return Ok(false);
        }
        let qc_path = source.join("model.qc");
        if !qc_path.is_file() {
            return Ok(false);
        }
        let qc = fs::read_to_string(qc_path)?;
        for line in qc.lines().filter(|l| {
            l.starts_with("$body ") || l.starts_with("$sequence ") || l.starts_with("studio ")
        }) {
            let file = line.split('"').nth(1).context("Invalid cached QC")?;
            if !source.join(file).is_file() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
/// Check that shared VTFs still contain the bytes the region references.
fn texture_files_current(
    manifest: &serde_json::Value,
    materials: &Path,
    verified: &mut export::TextureWriter,
) -> Result<bool> {
    let Some(images) = manifest
        .get("textureChecksums")
        .and_then(serde_json::Value::as_object)
    else {
        return Ok(false);
    };
    let Some(source) = manifest
        .get("sourceTextures")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(false);
    };
    if source.len() != images.len() {
        return Ok(false);
    }
    for value in source {
        let name = value.as_str().context("Invalid texture name in manifest")?;
        let Some(checksum) = images.get(name).and_then(serde_json::Value::as_u64) else {
            return Ok(false);
        };
        if !verified.verify(name, materials, u32::try_from(checksum)?)? {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Hash cache metadata and conversion options for build reuse.
#[allow(
    clippy::little_endian_bytes,
    reason = "the output file format specifies little-endian byte order"
)]
#[allow(
    clippy::shadow_reuse,
    reason = "local rebinding records successive numeric representations"
)]
#[allow(
    clippy::absolute_paths,
    reason = "qualified names identify the format or IO operation directly"
)]
#[allow(
    clippy::min_ident_chars,
    reason = "retain coordinate and channel notation shared with the native reference algorithm"
)]
fn fingerprint(
    root: &Path,
    scale: f32,
    max_triangles: NonZeroUsize,
    name: &str,
    skip_collision: bool,
) -> Result<u32> {
    let root = if root.join("main_file_cache.dat2").is_file()
        || root.join("main_file_cache.dat2.dat").is_file()
    {
        root.to_owned()
    } else {
        root.join("LIVE")
    };
    let mut files = fs::read_dir(&root)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    let mut hash = crc32fast::Hasher::new();
    hash.update(root.canonicalize()?.as_os_str().as_encoded_bytes());
    hash.update(env!("CARGO_PKG_VERSION").as_bytes());
    hash.update(&fs::read(std::env::current_exe()?)?);
    hash.update(&scale.to_bits().to_le_bytes());
    hash.update(&max_triangles.get().to_le_bytes());
    hash.update(name.as_bytes());
    hash.update(&[u8::from(skip_collision)]);
    for file in files {
        let filename = file
            .file_name()
            .context("Cache entry has no filename")?
            .to_string_lossy();
        if !filename.starts_with("main_file_cache.") {
            continue;
        }
        let metadata = fs::metadata(&file)?;
        hash.update(filename.as_bytes());
        hash.update(&metadata.len().to_le_bytes());
        hash.update(
            &metadata
                .modified()?
                .duration_since(UNIX_EPOCH)?
                .as_nanos()
                .to_le_bytes(),
        );
    }
    Ok(hash.finalize())
}

#[cfg(test)]
mod preview_tests {
    use super::preview_regions;
    use anyhow::{ensure, Result};

    #[test]
    #[allow(
        clippy::float_cmp,
        reason = "quarter-turns at scale 0.75 give exact offsets"
    )]
    fn preview_offsets_follow_compiled_terrain_axes() -> Result<()> {
        let regions = preview_regions(50, 50, 1, 0.75)?;
        ensure!(
            regions.len() == 9,
            "expected the center and eight neighbors"
        );
        for (id, expected) in [
            ("50_50", [0., 0.]),
            ("51_50", [0., 3072.]),
            ("50_51", [-3072., 0.]),
            ("49_49", [3072., -3072.]),
        ] {
            let region = regions.iter().find(|entry| entry.id == id);
            ensure!(
                region.map(|entry| entry.offset) == Some(expected),
                "incorrect translation for {id}"
            );
        }
        Ok(())
    }
}
