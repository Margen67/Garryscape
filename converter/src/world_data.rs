// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional 2009Scape server definitions for region music, NPCs and ground items.
use crate::{export::compiled_position, scenery::AmbientSource, terrain};
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};

/// Native server spawn record, shared by NPCs and ground items.
#[derive(Deserialize)]
struct SpawnRecord {
    /// A cache definition ID.
    #[serde(alias = "npc_id", alias = "item_id")]
    id: String,
    /// Brace-delimited native spawn tuples.
    loc_data: String,
}

/// Native music configuration record.
#[derive(Deserialize)]
struct MusicRecord {
    /// Cache song ID.
    id: String,
    /// Brace-delimited zone rectangles with optional bracketed exclusions.
    borders: String,
}

/// One native map rectangle associated with a cache song.
struct MusicZone {
    /// Cache song ID.
    id: u16,
    /// Inclusive West, South, East and North tile coordinates.
    bounds: [i32; 4],
    /// Rectangles within those bounds that select another song.
    exclusions: Vec<[i32; 4]>,
}

/// Native spawn tile and plane.
struct TileSpawn {
    /// Cache definition ID.
    id: u16,
    /// Tile within its region.
    tile: [i32; 2],
    /// Native map plane.
    plane: usize,
}

/// A placeholder located on a decoded terrain plane.
#[derive(Serialize)]
struct Placeholder {
    /// Cache definition ID.
    id: u16,
    /// Position within the compiled region.
    position: [f32; 3],
}

/// Source-space rectangle with exclusive maximum coordinates.
#[rustc_unchecked_type_alias]
type Rect = [f32; 4];

/// A song covering part of the region.
#[derive(Serialize)]
struct Track {
    /// Cache song ID.
    id: u16,
    /// Inclusive native tile coverage converted to Source coordinates.
    bounds: Rect,
    /// Holes resolved by the native zone definition.
    exclusions: Vec<Rect>,
}

/// Optional spawn information and scenery audio for the preview.
#[derive(Default, Serialize)]
pub(crate) struct RegionPreview {
    /// Audible scenery locations.
    ambience: Vec<AmbientSource>,
    /// NPC placeholders.
    npcs: Vec<Placeholder>,
    /// Ground-item placeholders.
    items: Vec<Placeholder>,
    /// Native positional music selection.
    music: Vec<Track>,
}

/// Records from the installation's server configuration.
#[derive(Default)]
pub(crate) struct WorldData {
    /// Value included in the region output fingerprint.
    checksum: u32,
    /// Native NPC spawn regions.
    npcs: BTreeMap<[i32; 2], Vec<TileSpawn>>,
    /// Native item spawn regions.
    items: BTreeMap<[i32; 2], Vec<TileSpawn>>,
    /// World-space native music zones.
    music: Vec<MusicZone>,
}

/// Read comma-separated numeric fields from one native tuple.
fn coordinates<const N: usize>(text: &str) -> Option<[i32; N]> {
    let mut fields = text.split(',');
    let mut values = [0_i32; N];
    for value in &mut values {
        *value = fields.next()?.trim().parse().ok()?;
    }
    Some(values)
}

/// Each native group begins with a brace and terminates at the next closing brace.
fn groups(text: &str) -> impl Iterator<Item = &str> {
    text.split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(group, _)| group))
}

/// Index native spawn records without changing the order within a region.
fn spawns(bytes: &[u8], ground_items: bool) -> Result<BTreeMap<[i32; 2], Vec<TileSpawn>>> {
    let mut index = BTreeMap::<_, Vec<_>>::new();
    for record in serde_json::from_slice::<Vec<SpawnRecord>>(bytes)? {
        let id = record.id.parse()?;
        for group in groups(&record.loc_data) {
            let tile = if ground_items {
                coordinates::<4>(group).map(|[_, east, north, plane]| [east, north, plane])
            } else {
                coordinates::<3>(group)
            };
            let [east, north, floor] = tile.context("Invalid 2009Scape spawn position")?;
            let plane = usize::try_from(floor)?;
            if plane < 4 {
                index
                    .entry([east.div_euclid(64), north.div_euclid(64)])
                    .or_default()
                    .push(TileSpawn {
                        id,
                        tile: [east.rem_euclid(64), north.rem_euclid(64)],
                        plane,
                    });
            }
        }
    }
    Ok(index)
}

impl WorldData {
    /// Value included in the region output fingerprint.
    pub(crate) const fn checksum(&self) -> u32 {
        self.checksum
    }

    /// Read the server placement and music tables once for all requested regions.
    pub(crate) fn load(directory: &Path) -> Result<Self> {
        let mut checksum = crc32fast::Hasher::new();
        let mut read = |name: &str| -> Result<Vec<u8>> {
            let path = directory.join(name);
            let bytes = fs::read(&path).with_context(|| format!("Reading {}", path.display()))?;
            checksum.update(&bytes);
            Ok(bytes)
        };
        let npcs = spawns(&read("npc_spawns.json")?, false)?;
        let items = spawns(&read("ground_spawns.json")?, true)?;
        let mut music = Vec::new();
        for record in serde_json::from_slice::<Vec<MusicRecord>>(&read("music_configs.json")?)? {
            let id = record.id.parse()?;
            for group in groups(&record.borders) {
                let bounds = coordinates(group).context("Invalid 2009Scape music zone")?;
                let exclusions = group
                    .split('[')
                    .skip(1)
                    .filter_map(|part| part.split_once(']'))
                    .map(|(part, _)| coordinates(part).context("Invalid 2009Scape music exclusion"))
                    .collect::<Result<Vec<_>>>()?;
                music.push(MusicZone {
                    id,
                    bounds,
                    exclusions,
                });
            }
        }
        Ok(Self {
            checksum: checksum.finalize(),
            npcs,
            items,
            music,
        })
    }

    /// Resolve spawn elevations and music rectangles for this region.
    #[allow(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::cast_precision_loss,
        clippy::default_numeric_fallback,
        clippy::float_arithmetic,
        reason = "convert bounded native map coordinates to Source units"
    )]
    pub(crate) fn region(
        &self,
        world: &terrain::World,
        scale: f32,
        ambience: Vec<AmbientSource>,
    ) -> RegionPreview {
        let region = [world.x, world.y];
        let placeholders = |index: &BTreeMap<_, Vec<TileSpawn>>| {
            index
                .get(&region)
                .into_iter()
                .flatten()
                .map(|spawn| {
                    let [east, north] = spawn.tile;
                    let elevation = terrain::hd_height(
                        [
                            world.tile(spawn.plane, east, north).height,
                            world.tile(spawn.plane, east + 1, north).height,
                            world.tile(spawn.plane, east + 1, north + 1).height,
                            world.tile(spawn.plane, east, north + 1).height,
                        ],
                        [0.5, 0.5],
                    );
                    Placeholder {
                        id: spawn.id,
                        position: compiled_position([
                            (east as f32 - 31.5) * 64. * scale,
                            (north as f32 - 31.5) * 64. * scale,
                            elevation * 0.5 * scale,
                        ]),
                    }
                })
                .collect()
        };
        let [left, bottom] = region.map(|coordinate| coordinate * 64);
        let source_rect = |[west, south, east, north]: [i32; 4]| {
            [
                -((north + 1 - bottom - 32) as f32) * 64. * scale,
                (west - left - 32) as f32 * 64. * scale,
                -((south - bottom - 32) as f32) * 64. * scale,
                (east + 1 - left - 32) as f32 * 64. * scale,
            ]
        };
        let music =
            self.music
                .iter()
                .filter_map(|zone| {
                    let [west, south, east, north] = zone.bounds;
                    (east >= left && west < left + 64 && north >= bottom && south < bottom + 64)
                        .then(|| Track {
                            id: zone.id,
                            bounds: source_rect(zone.bounds),
                            exclusions: zone.exclusions.iter().copied().map(source_rect).collect(),
                        })
                })
                .collect();
        RegionPreview {
            ambience,
            npcs: placeholders(&self.npcs),
            items: placeholders(&self.items),
            music,
        }
    }
}
