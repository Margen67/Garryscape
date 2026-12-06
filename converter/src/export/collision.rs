// SPDX-License-Identifier: AGPL-3.0-or-later
//! Terrain surface properties and static collision meshes for Garry's Mod.
use crate::region::{RegionMesh, Triangle};
use anyhow::{ensure, Context as _, Result};
use core::num::NonZeroUsize;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// One compiled terrain model and its physics asset.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TerrainModel {
    /// Source model path.
    model: String,
    /// Source physics material and model stem.
    surface_prop: String,
    /// Collision data path, absent for water.
    collision_path: Option<String>,
}

impl TerrainModel {
    /// Whether this model has a collision mesh.
    pub(super) const fn is_solid(&self) -> bool {
        self.collision_path.is_some()
    }
}

/// Resolve the cached textures to their Source surface properties.
#[allow(clippy::print_stderr, reason = "report missing cache texture mappings")]
pub(super) fn surface_props(baked: &RegionMesh) -> Result<Vec<String>> {
    let mapping: BTreeMap<i32, String> =
        serde_json::from_str(include_str!("../../../collision/regions.json"))?;
    let mut missing = BTreeSet::new();
    let mut props = Vec::with_capacity(baked.materials.len());
    for surface in &baked.materials {
        let prop = if let Some(prop) = mapping.get(&surface.texture) {
            ensure!(
                !prop.is_empty() && prop.bytes().all(|ch| ch.is_ascii_lowercase() || ch == b'_'),
                "Invalid surface property {prop:?} for texture {}",
                surface.texture
            );
            prop.as_str()
        } else {
            if missing.insert(surface.texture) {
                eprintln!(
                    "Warning: no region surface property for texture {}; using concrete",
                    surface.texture
                );
            }
            "concrete"
        };
        props.push(prop.to_owned());
    }
    Ok(props)
}

/// Opposite corners of the region water volume.
#[derive(Serialize)]
pub(super) struct WaterBounds([[f32; 3]; 2]);

/// Write model and collision assets grouped by surface property.
pub(super) fn write_models(
    baked: &RegionMesh,
    root: &Path,
    region_path: &str,
    props: &[String],
    max_triangles: NonZeroUsize,
) -> Result<(Vec<TerrainModel>, Option<WaterBounds>)> {
    let mut groups: BTreeMap<&str, Vec<Triangle>> = BTreeMap::new();
    for triangle in &baked.triangles {
        let prop = props
            .get(triangle.material)
            .context("Invalid terrain material")?;
        groups.entry(prop).or_default().push(triangle.clone());
    }
    let mut models = Vec::new();
    let mut water = None;
    for (prop, triangles) in groups {
        let model = format!("garryscape/{region_path}/{prop}");
        let source = root.join("source").join(prop);
        fs::create_dir_all(&source)?;
        super::dmx::write(&triangles, &source, region_path, prop, max_triangles)?;
        let collision_path = if prop == "water" {
            water = Some(water_bounds(&triangles, baked));
            None
        } else {
            let relative = format!("data/garryscape/collision/{region_path}/{prop}.json");
            let path = root.join("game").join(&relative);
            fs::create_dir_all(path.parent().context("Missing collision directory")?)?;
            let vertices: Vec<_> = triangles
                .iter()
                .flat_map(|triangle| {
                    triangle
                        .vertices
                        .map(|vertex| compiled_position(vertex.pos))
                })
                .collect();
            fs::write(path, serde_json::to_vec(&vertices)?)?;
            Some(relative)
        };
        models.push(TerrainModel {
            model: format!("models/{model}.mdl"),
            surface_prop: prop.to_owned(),
            collision_path,
        });
    }
    ensure!(!models.is_empty(), "Region has no terrain models");
    Ok((models, water))
}

/// Match `StudioMDL`'s default 90-degree yaw from DMX to compiled model space.
#[allow(
    clippy::float_arithmetic,
    reason = "quarter-turn coordinate conversion"
)]
fn compiled_position([x, y, z]: [f32; 3]) -> [f32; 3] {
    [-y, x, z]
}

/// Enclose the water triangles above the underwater terrain.
#[allow(clippy::float_arithmetic, reason = "bounds are in Source units")]
fn water_bounds(triangles: &[Triangle], baked: &RegionMesh) -> WaterBounds {
    let mut mins = [f32::INFINITY; 3];
    let mut maxs = [f32::NEG_INFINITY; 3];
    for vertex in triangles.iter().flat_map(|triangle| triangle.vertices) {
        for ((min, max), coord) in mins
            .iter_mut()
            .zip(&mut maxs)
            .zip(compiled_position(vertex.pos))
        {
            *min = min.min(coord);
            *max = max.max(coord);
        }
    }
    let bottom = baked
        .triangles
        .iter()
        .filter(|triangle| triangle.underwater)
        .flat_map(|triangle| triangle.vertices)
        .map(|vertex| vertex.pos[2])
        .fold(mins[2], f32::min);
    mins[2] = bottom.min(maxs[2] - 1.);
    WaterBounds([mins, maxs])
}
