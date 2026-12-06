// SPDX-License-Identifier: AGPL-3.0-or-later
//! Offline landscape key discovery and JS5 XTEA decryption.

use anyhow::{bail, ensure, Context as _, Result};
use core::result::Result as ParseResult;
use serde::Deserialize;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// Supported JSON distributions of region keys.
#[derive(Deserialize)]
#[serde(untagged)]
enum KeyFile {
    /// 2009Scape server configuration.
    Server {
        /// Keys indexed by their packed region numbers.
        xteas: Vec<Entry>,
    },
    /// Per-cache `OpenRS2` Archive key export.
    Archive(Vec<ArchiveEntry>),
}

/// One `OpenRS2` Archive key entry.
#[derive(Deserialize)]
struct ArchiveEntry {
    /// Packed region number if this is a landscape archive.
    mapsquare: Option<u16>,
    /// The signed representation of the four key words.
    key: [i32; 4],
}

impl KeyFile {
    /// Decode the matching key and leave other regions untouched.
    fn lookup(self, region: u16) -> Result<Option<[u32; 4]>> {
        match self {
            Self::Server { xteas } => {
                let Some(entry) = xteas
                    .into_iter()
                    .find(|entry| entry.region_id.parse() == Ok(region))
                else {
                    return Ok(None);
                };
                let words = entry
                    .keys
                    .split(',')
                    .map(|word| word.trim().parse::<i32>().map(i32::cast_unsigned))
                    .collect::<ParseResult<Vec<_>, _>>()
                    .context("Expected signed 32-bit XTEA words")?;
                Ok(Some(
                    words.try_into().ok().context("Expected four XTEA words")?,
                ))
            }
            Self::Archive(entries) => Ok(entries
                .into_iter()
                .find(|entry| entry.mapsquare == Some(region))
                .map(|entry| entry.key.map(i32::cast_unsigned))),
        }
    }
}

/// One key entry in the 2009Scape configuration.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    /// Packed region number, represented as a decimal string by the server.
    region_id: String,
    /// Four comma-separated signed 32-bit words.
    keys: String,
}

/// Find the key for one region and the file it came from.
pub(crate) fn find(
    root: &Path,
    explicit: Option<&Path>,
    region: u16,
) -> Result<([u32; 4], PathBuf)> {
    let absolute_root = root
        .canonicalize()
        .context("Resolving cache path for XTEA discovery")?;
    let candidates = explicit.map_or_else(
        || {
            absolute_root
                .ancestors()
                .take(4)
                .flat_map(|directory| {
                    [
                        "xteas.json",
                        "data/configs/xteas.json",
                        "singleplayer/game/data/configs/xteas.json",
                    ]
                    .map(|relative| directory.join(relative))
                })
                .collect()
        },
        |path| vec![path.to_owned()],
    );
    for path in candidates {
        let bytes = match fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound && explicit.is_none() => continue,
            result => {
                result.with_context(|| format!("Reading XTEA keys from {}", path.display()))?
            }
        };
        let config: KeyFile = serde_json::from_slice(&bytes).with_context(|| {
            format!(
                "Invalid XTEA key file {} (expected 2009Scape or OpenRS2 JSON)",
                path.display()
            )
        })?;
        let found = config.lookup(region).with_context(|| {
            format!("Invalid XTEA key for region {region} in {}", path.display())
        })?;
        if let Some(key) = found {
            ensure!(
                key != [0; 4],
                "No nonzero XTEA key for region {region} in {}",
                path.display()
            );
            return Ok((key, path));
        }
        if explicit.is_some() {
            bail!("No XTEA key for region {region} in {}", path.display());
        }
    }
    bail!("No XTEA key for region {region}. Set --xtea-keys PATH (PowerShell: -XteaKeys PATH) to a 2009Scape or OpenRS2 XTEA key file")
}

/// Decrypt complete eight-byte JS5 blocks, leaving any trailing partial block alone.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::default_numeric_fallback,
    clippy::indexing_slicing,
    clippy::big_endian_bytes,
    reason = "the cache uses big-endian XTEA blocks and arithmetic modulo 2^32"
)]
pub(crate) fn decrypt(data: &mut [u8], key: [u32; 4]) {
    const DELTA: u32 = 0x9e37_79b9;
    for block in data.as_chunks_mut::<8>().0 {
        let packed = u64::from_be_bytes(*block);
        let mut left = (packed >> 32) as u32;
        let mut right = packed as u32;
        let mut sum = DELTA.wrapping_mul(32);
        let mix = |value: u32| ((value << 4) ^ (value >> 5)).wrapping_add(value);
        for _ in 0..32 {
            right =
                right.wrapping_sub(mix(left) ^ sum.wrapping_add(key[((sum >> 11) & 3) as usize]));
            sum = sum.wrapping_sub(DELTA);
            left = left.wrapping_sub(mix(right) ^ sum.wrapping_add(key[(sum & 3) as usize]));
        }
        block[..4].copy_from_slice(&left.to_be_bytes());
        block[4..].copy_from_slice(&right.to_be_bytes());
    }
}

/// Regression checks for the block operation used by native landscapes.
#[cfg(test)]
mod tests;
