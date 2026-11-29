// SPDX-License-Identifier: AGPL-3.0-or-later
//! Export stock screenspace_general material bindings for the existing atlas.
use crate::region::RegionMesh;
use anyhow::{Context as _, Result};
use core::fmt::Write as _;
use std::{fs, path::Path};

/// Existing EGSM shader containing the shared sampling and mask code.
const EGSM: &str = include_str!("../../../addons/garryscape/lua/garryscape/atlas_shader.lua");
/// Stock pixel shader template for the shared sampling functions.
const PIXEL: &str = include_str!("../../shaders/terrain_ps.hlsl");
/// Stock vertex shader for the unanimated region model.
const VERTEX: &str = include_str!("../../shaders/terrain_vs.hlsl");

/// Emit stock VMTs and shader source alongside the QC.
pub(super) fn write(
    baked: &RegionMesh,
    source: &Path,
    materials: &Path,
    namespace: &str,
    id: &str,
) -> Result<()> {
    let (_, pixel_tail) = EGSM
        .split_once("float4 SampleLevel")
        .context("Missing shared atlas shader functions")?;
    let (sampling, _) = pixel_tail
        .split_once("float4 main(PS_INPUT")
        .context("Missing atlas shader entry point")?;
    let functions = format!("float4 SampleLevel{sampling}");
    fs::write(
        source.join("terrain_ps.hlsl"),
        PIXEL.replace(
            "// SHARED_ATLAS: insert shared atlas sampling and RT4 blending functions here.",
            &functions,
        ),
    )?;
    fs::write(source.join("terrain_vs.hlsl"), VERTEX)?;
    let atlas = format!("models/garryscape/{namespace}/regions/{id}");
    let [control_x, control_y, control_size, _] = baked.blending.rect;
    for (index, surface) in baked.materials.iter().enumerate() {
        let mut vmt = format!(
            "\"screenspace_general\"\n{{\n\"$pixshader\" \"garryscape_terrain_ps30\"\n\"$vertexshader\" \"garryscape_terrain_vs30\"\n\"$basetexture\" \"{atlas}\"\n\"$model\" \"1\"\n\"$softwareskin\" \"1\"\n\"$vertexnormal\" \"1\"\n\"$cull\" \"1\"\n\"$depthtest\" \"1\"\n"
        );
        if surface.water {
            vmt.push_str("\"$alphablend\" \"1\"\n\"$translucent\" \"1\"\n");
        }
        let constants = [
            surface.rect.map(|value| value.to_string()),
            surface.tint.map(|value| value.to_string()),
            [baked.width, baked.height, control_x, control_y].map(|value| value.to_string()),
            [
                surface.scale.to_string(),
                u8::from(surface.water).to_string(),
                control_size.to_string(),
                "0".to_owned(),
            ],
            baked.mapping.map(|value| value.to_string()),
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
