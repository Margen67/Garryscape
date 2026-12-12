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
    /// Whether the compiler should produce a physics companion.
    solid: bool,
}

impl TerrainModel {
    /// Whether this model has a collision mesh.
    pub(super) const fn is_solid(&self) -> bool {
        self.solid
    }
}

/// Resolve the cached textures to their Source surface properties.
#[allow(clippy::print_stderr, reason = "report missing cache texture mappings")]
pub(super) fn surface_props(baked: &RegionMesh) -> Result<Vec<String>> {
    let mapping: BTreeMap<i32, String> =
        serde_json::from_str(include_str!("../../../overrides/2009scape/textures.json"))?;
    let mut missing = BTreeSet::new();
    let mut props = Vec::with_capacity(baked.materials.len());
    for surface in &baked.materials {
        let prop = if let Some(liquid) = surface.liquid {
            liquid
        } else if let Some(prop) = mapping.get(&surface.texture) {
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

/// Totals across all terrain collision meshes in one region.
#[derive(Default, Serialize)]
pub(super) struct CollisionCounts {
    /// Points sent to `StudioMDL`.
    pub vertices: usize,
    /// Triangle faces sent to `StudioMDL`.
    pub triangles: usize,
}

impl CollisionCounts {
    /// Reject collision that exceeds the input budgets for the named scope.
    pub(super) fn check(&self, scope: &str) -> Result<()> {
        const MAX_VERTICES: usize = 20_000;
        const MAX_TRIANGLES: usize = 10_000;
        ensure!(
            self.vertices <= MAX_VERTICES && self.triangles <= MAX_TRIANGLES,
            "{scope} collision exceeds the DMX budget: {} vertices (limit {MAX_VERTICES}), {} triangles (limit {MAX_TRIANGLES})",
            self.vertices,
            self.triangles
        );
        Ok(())
    }
}

/// Opposite corners of the region water volume.
#[derive(Serialize)]
pub(super) struct WaterBounds([[f32; 3]; 2]);

/// Source surface properties that represent a Waterleveler volume.
pub(super) fn is_liquid(prop: &str) -> bool {
    matches!(prop, "water" | "slime")
}

/// Write model and collision assets grouped by surface property.
#[allow(
    clippy::print_stderr,
    reason = "report large terrain collision to the user"
)]
pub(super) fn write_models(
    baked: &RegionMesh,
    root: &Path,
    region_path: &str,
    props: &[String],
    max_triangles: NonZeroUsize,
    skip_collision: bool,
) -> Result<(Vec<TerrainModel>, Option<WaterBounds>, CollisionCounts)> {
    let mut groups: BTreeMap<&str, Vec<Triangle>> = BTreeMap::new();
    for triangle in &baked.triangles {
        let prop = props
            .get(triangle.material)
            .context("Invalid terrain material")?;
        groups.entry(prop).or_default().push(triangle.clone());
    }
    let mut models = Vec::new();
    let water_triangles: Vec<_> = baked.triangles.iter().filter(|face| face.water).collect();
    let water = (!water_triangles.is_empty()).then(|| water_bounds(water_triangles, baked));
    let mut counts = CollisionCounts::default();
    for (prop, triangles) in groups {
        let model = format!("garryscape/{region_path}/{prop}");
        let source = root.join("source").join(prop);
        fs::create_dir_all(&source)?;
        let solid = !skip_collision && triangles.iter().any(|face| !face.water);
        let collision =
            super::dmx::write(&triangles, &source, region_path, prop, max_triangles, solid)?;
        counts.vertices = counts.vertices.saturating_add(collision.vertices);
        counts.triangles = counts.triangles.saturating_add(collision.triangles);
        models.push(TerrainModel {
            model: format!("models/{model}.mdl"),
            surface_prop: prop.to_owned(),
            solid,
        });
    }
    ensure!(!models.is_empty(), "Region has no terrain models");
    if let Err(warning) = counts.check("Combined terrain") {
        eprintln!("Warning: {warning}");
    }
    Ok((models, water, counts))
}

/// Match `StudioMDL`'s default 90-degree yaw from DMX to compiled model space.
#[allow(
    clippy::float_arithmetic,
    reason = "quarter-turn coordinate conversion"
)]
pub(crate) fn compiled_position([x, y, z]: [f32; 3]) -> [f32; 3] {
    [-y, x, z]
}

/// Enclose the water triangles above the underwater terrain.
#[allow(clippy::float_arithmetic, reason = "bounds are in Source units")]
fn water_bounds(triangles: Vec<&Triangle>, baked: &RegionMesh) -> WaterBounds {
    let mut mins = [f32::INFINITY; 3];
    let mut maxs = [f32::NEG_INFINITY; 3];
    for vertex in triangles.into_iter().flat_map(|triangle| triangle.vertices) {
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
    mins[2] = (bottom.min(maxs[2] - 1.) - 1.).floor();
    WaterBounds([mins, maxs])
}

#[cfg(test)]
mod tests {
    use super::{surface_props, CollisionCounts};
    use crate::region::{RegionMesh, Surface};
    use anyhow::{ensure, Result};
    use std::collections::BTreeMap;

    #[test]
    #[allow(clippy::unwrap_used, reason = "the exact limit must be accepted")]
    fn terrain_dmx_budget_accepts_the_limit_and_rejects_either_excess() {
        let mut counts = CollisionCounts {
            vertices: 20_000,
            triangles: 10_000,
        };
        counts.check("Model").unwrap();
        counts.vertices = 20_001;
        assert!(counts.check("Model").is_err());
        counts.vertices = 20_000;
        counts.triangles = 10_001;
        assert!(counts.check("Model").is_err());
    }

    #[test]
    fn solid_terrain_keeps_its_mapped_slime_surface_property() -> Result<()> {
        let mesh = RegionMesh {
            triangles: Vec::new(),
            scale: 1.,
            images: BTreeMap::new(),
            tiles: 0,
            bounds: [[0.; 3]; 2],
            plane_triangles: [0; 4],
            underwater_triangles: 0,
            materials: vec![Surface {
                tint: [1.; 4],
                texture: 651,
                water: false,
                liquid: None,
                water_color: None,
                scale: 1.,
            }],
        };
        ensure!(
            surface_props(&mesh)? == ["slime"],
            "mapped slime property changed"
        );
        Ok(())
    }
}
