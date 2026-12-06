// SPDX-License-Identifier: AGPL-3.0-or-later
//! Surface noise from the RT4 client's `RidgedNoiseTexture` and `PerlinNoiseGenerator`.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    clippy::integer_division_remainder_used,
    clippy::modulo_arithmetic,
    clippy::default_numeric_fallback,
    reason = "bounded coordinates and native fixed-point truncation"
)]

use crate::textures::Random;
use anyhow::Result;
use core::array::from_fn;

/// Side length of the native water texture.
const SIZE: i32 = 64;
/// Fixed-point representation of one.
const ONE: i32 = 4096;

/// Build the seeded RT4 gradient permutation.
fn permutation() -> Result<[usize; 512]> {
    let mut random = Random::new(8);
    let mut table = [0; 512];
    for (index, value) in table.iter_mut().take(255).enumerate() {
        *value = index;
    }
    for remaining in (1..=255).rev() {
        let index = random.next(remaining)? as usize;
        let last = remaining as usize;
        table.swap(index, last);
        table[last + 256] = table[last];
    }
    Ok(table)
}

/// Apply RT4's fixed-point quintic smoothing curve.
const fn fade(value: i32) -> i32 {
    let cubed = (value * ((value * value) >> 12)) >> 12;
    let factor = ((value * (value * 6 - 61440)) >> 12) + 40960;
    (cubed * factor) >> 12
}

/// Sample the native hashed gradient.
const fn gradient([x, y, z]: [i32; 3], hash: usize) -> i32 {
    let direction = hash & 15;
    let first = if direction < 8 { x } else { z };
    let second = match direction {
        0..=3 => z,
        12 | 14 => x,
        _ => y,
    };
    let signed_first = if direction & 1 == 0 { first } else { -first };
    let signed_second = if direction & 2 == 0 { second } else { -second };
    signed_first + signed_second
}

/// Interpolate two native fixed-point samples.
const fn mix(first: i32, second: i32, weight: i32) -> i32 {
    first + (((second - first) * weight) >> 12)
}

/// Sample one tileable octave of gradient noise.
fn perlin(point: [i32; 3], octave: i32, table: &[usize; 512]) -> i32 {
    let period = [8 << octave, 8 << octave, 2 << octave];
    let cell = from_fn::<_, 3, _>(|axis| (point[axis] * period[axis]) >> 12);
    let [x, y, z] = from_fn(|axis| (point[axis] * period[axis]) & (ONE - 1));
    let interpolate_z = |(corner_z, offset_z)| {
        let perm_z = table[((cell[2] + corner_z) % period[2]) as usize];
        let interpolate_y = |(corner_y, offset_y)| {
            let perm_y = table[perm_z + ((cell[1] + corner_y) % period[1]) as usize];
            let first = table[perm_y + cell[0] as usize];
            let second = table[perm_y + ((cell[0] + 1) % period[0]) as usize];
            mix(
                gradient([x, z + offset_z, y + offset_y], first),
                gradient([x - ONE, z + offset_z, y + offset_y], second),
                fade(x),
            )
        };
        mix(interpolate_y((0, 0)), interpolate_y((1, -ONE)), fade(y))
    };
    mix(interpolate_z((0, 0)), interpolate_z((1, -ONE)), fade(z))
}

/// Combine five ridged octaves into luminance and alpha volume texels.
fn pixels() -> Result<Vec<u8>> {
    // floor(pow(0.5, -double(0.1f)) * 4096)
    const INITIAL_WEIGHT: i32 = 4389;
    let table = permutation()?;
    let mut pixels = Vec::with_capacity((SIZE * SIZE * SIZE * 4) as usize);
    for z in 0..SIZE {
        for y in 0..SIZE {
            for x in 0..SIZE {
                let point = [x * 64, y * 64, z * 64];
                let mut total = 0;
                let mut signal = ONE;
                let mut weight = ONE;
                for octave in 0..5 {
                    let ridge = 2252 - perlin(point, octave, &table).abs();
                    let amplitude = (3 * signal).clamp(0, ONE);
                    signal = (((ridge * ridge) >> 12) * amplitude) >> 12;
                    total += (signal * weight) >> 12;
                    weight = (weight * INITIAL_WEIGHT) >> 12;
                }
                let value = (total >> 4).clamp(0, 255);
                let luminance = ((value * 3) >> 5) as u8;
                pixels.extend_from_slice(&[luminance, luminance, luminance, (value >> 2) as u8]);
            }
        }
    }
    Ok(pixels)
}

/// Encode the RT4 luminance/alpha volume as a single-mip RGBA8888 VTF.
pub(super) fn texture() -> Result<Vec<u8>> {
    let mut texture = super::vtf::volume_header();
    texture.extend_from_slice(&pixels()?);
    Ok(texture)
}
