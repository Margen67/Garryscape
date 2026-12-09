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
mod xtea;

use anyhow::{bail, ensure, Context as _, Result};
use std::io::ErrorKind;
use std::{
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
/// Command-line usage and supported options.
const HELP:&str="Garryscape offline converter\n\n  garryscape-convert regions <x> <y> [--cache PATH] [--output PATH] [--xtea-keys PATH]\n      [--scale 0.68] [--name 2009scape] [--max-triangles 10316] [--skip-collision] [--rebuild]\n  garryscape-convert inspect-cache <native-cache-directory>\n\nExports terrain and static scenery.\nAn empty --name uses the revision number (530).";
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
        "Only regions are implemented in this milestone.\n{HELP}"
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
    let mut scale = 0.68_f32;
    let mut max_triangles = export::dmx::MAX_TRIANGLES;
    let mut name = "2009scape".to_owned();
    let mut rebuild = false;
    let mut skip_collision = false;
    let mut preview_model = None;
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
            _ => {}
        }
        let value = args
            .next()
            .with_context(|| format!("{arg} requires a value"))?;
        match arg.as_str() {
            "--cache" => cache_path = Some(value.into()),
            "--output" => output = value.into(),
            "--xtea-keys" => xtea_keys = Some(value.into()),
            "--scale" => scale = parse_scale(&value)?,
            "--name" => name = value,
            "--preview-model" => preview_model = Some(value),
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
    let landscape = scenery::read_landscape(&mut cache, &cache_path, xtea_keys.as_deref(), x, y)?;
    let id = format!("{x}_{y}");
    let namespace_root = output.join(&name);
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
    let model_fingerprint = fingerprint(&cache_path, scale, max_triangles, &name, skip_collision)?;
    let mut region_hash = crc32fast::Hasher::new_with_initial(model_fingerprint);
    region_hash.update(&[x, y]);
    if let Some(selection) = preview_model.as_deref() {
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
                    && outputs_present(&build, &name, &id, &namespace_root)?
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
    let world = terrain::World::load(&mut cache, i32::from(x), i32::from(y))?;
    let baked = region::build(&mut cache, &world, scale)?;
    let placements = scenery::load(&mut cache, &world, scale, landscape)?;
    let scenery = export::scenery::write(
        &mut cache,
        &namespace_root,
        &name,
        &id,
        &shared_images,
        model_fingerprint,
        scale,
        max_triangles,
        skip_collision,
        preview_model.as_deref(),
        placements,
    )?;
    export::write(
        &baked,
        &namespace_root,
        &name,
        &id,
        max_triangles,
        &shared_images,
        &scenery,
        skip_collision,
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
fn outputs_present(build: &Path, name: &str, id: &str, namespace_root: &Path) -> Result<bool> {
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
    let Some(textures) = manifest
        .get("sourceTextures")
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(false);
    };
    for texture_value in textures {
        let texture = texture_value
            .as_str()
            .context("Invalid texture name in manifest")?;
        if !namespace_root
            .join(format!("materials/garryscape/{name}/{texture}.vtf"))
            .is_file()
        {
            return Ok(false);
        }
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
                || (prop != "none" && !source.join("batch.json").is_file())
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
fn texture_files_current(manifest: &serde_json::Value, materials: &Path) -> Result<bool> {
    let Some(images) = manifest
        .get("textureChecksums")
        .and_then(serde_json::Value::as_object)
    else {
        return Ok(false);
    };
    for (texture, expected) in images {
        let file = materials.join(format!("{texture}.vtf"));
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if expected.as_u64() != Some(u64::from(crc32fast::hash(&bytes))) {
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
    max_triangles: core::num::NonZeroUsize,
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
