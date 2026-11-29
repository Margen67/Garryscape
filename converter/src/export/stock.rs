// SPDX-License-Identifier: AGPL-3.0-or-later
//! Export stock screenspace_general material bindings for the existing atlas.
use super::ShaderMode;
use crate::region::RegionMesh;
use anyhow::{ensure, Context as _, Result};
use core::fmt::Write as _;
use std::{fs, path::Path};

/// Existing EGSM shader containing the shared sampling and mask code.
const EGSM: &str = include_str!("../../../addons/garryscape/lua/garryscape/atlas_shader.lua");
/// Stock pixel shader template for the shared sampling functions.
const PIXEL: &str = include_str!("../../shaders/terrain_ps.hlsl");
/// Stock vertex shader for the unanimated region model.
const VERTEX: &str = include_str!("../../shaders/terrain_vs.hlsl");

/// Texture-independent diagnostic pixel shader.
const DEBUG_PIXEL: &str = include_str!("../../shaders/terrain_debug_ps.hlsl");

/// Pack the region and aligned atlas origin into exactly representable shader floats.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "validated power-of-two atlas coordinates fit exactly in the shader constant"
)]
fn packed_constants(id: &str, control_x: usize, control_y: usize) -> Result<(usize, u16)> {
    let (x, y) = id
        .split_once('_')
        .context("Invalid stock terrain region ID")?;
    let region = u16::from(x.parse::<u8>()?) | (u16::from(y.parse::<u8>()?) << 8_u32);
    ensure!(
        control_x < 8192
            && control_y < 8192
            && control_x.is_multiple_of(4)
            && control_y.is_multiple_of(4),
        "Stock blend controls require a four-texel aligned origin in an atlas up to 8192 pixels"
    );
    Ok(((control_x >> 2) | (control_y << 9), region))
}

/// Emit region VMTs and namespace-wide reusable shader sources.
pub(super) fn write(
    baked: &RegionMesh,
    root: &Path,
    materials: &Path,
    namespace: &str,
    id: &str,
    shader_mode: ShaderMode,
) -> Result<()> {
    let (_, pixel_tail) = EGSM
        .split_once("float4 SampleLevel")
        .context("Missing shared atlas shader functions")?;
    let (sampling, _) = pixel_tail
        .split_once("float4 main(PS_INPUT")
        .context("Missing atlas shader entry point")?;
    let functions = format!("float4 SampleLevel{sampling}");
    let shaders = root
        .parent()
        .and_then(Path::parent)
        .context("Missing namespace output directory")?
        .join("shaders");
    fs::create_dir_all(&shaders)?;
    fs::write(
        shaders.join("terrain_ps.hlsl"),
        PIXEL.replace(
            "// SHARED_ATLAS: insert shared atlas sampling and RT4 blending functions here.",
            &functions,
        ),
    )?;
    fs::write(shaders.join("terrain_vs.hlsl"), VERTEX)?;
    fs::write(shaders.join("terrain_debug_ps.hlsl"), DEBUG_PIXEL)?;
    let pixel_shader = if matches!(shader_mode, ShaderMode::Debug) {
        "garryscape_terrain_debug_ps30"
    } else {
        "garryscape_terrain_ps30"
    };
    let atlas = format!("models/garryscape/{namespace}/regions/{id}");
    let [control_x, control_y, control_size, _] = baked.blending.rect;
    let (control_origin, region) = packed_constants(id, control_x, control_y)?;
    for (index, surface) in baked.materials.iter().enumerate() {
        let mut vmt = format!(
            "\"screenspace_general\"\n{{\n\"$pixshader\" \"{pixel_shader}\"\n\"$vertexshader\" \"garryscape_terrain_vs30\"\n\"$basetexture\" \"{atlas}\"\n\"$texture1\" \"{atlas}\"\n\"$linearread_texture1\" \"1\"\n\"$pointsample_texture1\" \"1\"\n\"$model\" \"1\"\n\"$softwareskin\" \"1\"\n\"$vertexnormal\" \"1\"\n\"$cull\" \"1\"\n\"$depthtest\" \"1\"\n"
        );
        if surface.water && !matches!(shader_mode, ShaderMode::Debug) {
            vmt.push_str("\"$alphablend\" \"1\"\n\"$translucent\" \"1\"\n");
        }
        let constants = [
            surface.rect.map(|value| value.to_string()),
            surface.tint.map(|value| value.to_string()),
            [
                baked.width.to_string(),
                baked.height.to_string(),
                control_origin.to_string(),
                baked
                    .mapping
                    .first()
                    .context("Missing terrain scale")?
                    .to_string(),
            ],
            [
                surface.scale.to_string(),
                if surface.water && !matches!(shader_mode, ShaderMode::Debug) {
                    "-1"
                } else {
                    "1"
                }
                .to_owned(),
                control_size.to_string(),
                region.to_string(),
            ],
        ];
        for (register, values) in constants.into_iter().enumerate() {
            for (channel, value) in ["x", "y", "z", "w"].into_iter().zip(values) {
                writeln!(vmt, "\"$c{register}_{channel}\" \"{value}\"")?;
            }
        }
        vmt.push_str("}\n");
        fs::write(materials.join(format!("{id}_{index}.vmt")), vmt)?;
    }
    Ok(())
}
