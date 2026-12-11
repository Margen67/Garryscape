// SPDX-License-Identifier: AGPL-3.0-or-later
//! Revision-530 procedural bark pattern. See third_party/rt4-NOTICE.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::default_numeric_fallback,
    clippy::indexing_slicing,
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    reason = "fixed-point arithmetic and bounded, wrapped texture coordinates"
)]

use super::{wrap, Image, Op, Random};
use anyhow::{ensure, Context as _, Result};
use core::mem;

/// Horizontal interval and lower edge of a branch in the previous row.
#[derive(Clone, Copy)]
struct Band {
    /// Inclusive left edge when finding the branch under a new endpoint.
    start: i32,
    /// Right edge, shared with the next band.
    end: i32,
    /// Height reached by this band.
    bottom: i32,
}

/// Corner fade and brightness parameters for one bark-pattern node.
struct BarkEdges {
    /// Maximum corner size in pixels.
    corner: i32,
    /// Range of random reductions in corner size.
    corner_variation: i32,
    /// Range of random reductions in brightness.
    brightness_variation: i32,
    /// Multiply the horizontal and vertical fades at the corners.
    multiply: bool,
}

/// Draw one horizontally wrapped branch with the cache's corner falloff.
fn branch(
    output: &mut Image,
    size: usize,
    rng: &mut Random,
    edges: &BarkEdges,
    [left, top, width, height]: [i32; 4],
) -> Result<()> {
    let brightness = if edges.brightness_variation > 0 {
        4096 - rng.next(edges.brightness_variation)?
    } else {
        4096
    };
    let corner = if edges.corner_variation > 0 {
        edges.corner - rng.next(edges.corner_variation)?
    } else {
        edges.corner
    };
    // The native node consumes these random values even for empty gap fills.
    let corner_width = corner.max(0).min(width / 2);
    let corner_height = corner.max(0).min(height / 2);
    for row in top..top + height {
        let offset = row - top;
        let vertical = offset.min(height - offset - 1);
        let row_fade = if vertical < corner_height {
            vertical * brightness / corner_height
        } else {
            brightness
        };
        for column in 0..width {
            let horizontal = column.min(width - column - 1);
            let value = if horizontal >= corner_width {
                row_fade
            } else {
                let column_fade = horizontal * brightness / corner_width;
                if vertical >= corner_height {
                    column_fade
                } else if edges.multiply {
                    column_fade.wrapping_mul(row_fade) >> 12
                } else {
                    column_fade.min(row_fade)
                }
            };
            output[usize::try_from(row)? * size + wrap(left + column, size)] = [value; 3];
        }
    }
    Ok(())
}

/// Wrap endpoints while retaining the final boundary for inclusive band lookups.
const fn wrap_endpoint(endpoint: i32, dimension: i32) -> i32 {
    if endpoint < 0 {
        endpoint + dimension
    } else if endpoint > dimension {
        endpoint - dimension
    } else {
        endpoint
    }
}

/// Find the first preceding band containing an endpoint, scanning from the last one used.
fn find_band(bands: &[Band], cursor: usize, endpoint: i32) -> Result<usize> {
    (0..bands.len())
        .map(|step| (cursor + step) % bands.len())
        .find(|&index| (bands[index].start..=bands[index].end).contains(&endpoint))
        .context("Missing bark-pattern band")
}

/// Stack seeded irregular branches and fill gaps between overlapping rows.
#[allow(
    clippy::too_many_lines,
    reason = "preserve seeded draw order and the native band endpoints together"
)]
pub(super) fn render(op: &Op, output: &mut Image, size: usize) -> Result<()> {
    let dimension = i32::try_from(size)?;
    let min_width = (dimension * op.v(1, 1024)) >> 12;
    let max_width = (dimension * op.v(2, 2048)) >> 12;
    let min_height = (dimension * op.v(3, 409)) >> 12;
    let max_height = (dimension * op.v(4, 819)) >> 12;
    if max_height <= 1 {
        return Ok(());
    }
    ensure!(
        min_width > 0 && min_width < max_width && min_height < max_height,
        "Invalid bark-pattern branch dimensions"
    );

    let corner = ((dimension / 8) * op.v(5, 1024)) >> 12;
    let edges = BarkEdges {
        corner,
        corner_variation: (op.v(7, 1024) * corner) >> 12,
        brightness_variation: op.v(8, 1024),
        multiply: op.v(6, 0) == 0,
    };
    let mut rng = Random::new(op.v(0, 0));
    let mut previous: Vec<Band> = Vec::new();
    let mut current = Vec::new();
    let mut offset = 0;
    let mut previous_offset = 0;
    loop {
        let delta = offset - previous_offset;
        let mut cursor = if previous.is_empty() {
            0
        } else {
            find_band(&previous, 0, wrap_endpoint(delta, dimension))?
        };
        let mut all_clipped = true;
        let mut start = 0;
        while start < dimension {
            let width = min_width + rng.next(max_width - min_width)?;
            let mut height = min_height + rng.next(max_height - min_height)?;
            let end = (start + width).min(dimension);
            let mut top = 0;
            if !previous.is_empty() {
                let end_wrapped = wrap_endpoint(delta + end, dimension);
                let next = find_band(&previous, cursor, end_wrapped)?;
                top = previous[cursor].bottom;
                if next != cursor {
                    let start_wrapped = wrap_endpoint(delta + start, dimension);
                    let span = (next + previous.len() - cursor) % previous.len();
                    let crossed = (0..=span).map(|step| previous[(cursor + step) % previous.len()]);
                    top = crossed
                        .clone()
                        .fold(top, |highest, band| highest.max(band.bottom));
                    for band in crossed.filter(|band| band.bottom < top) {
                        let (left, right) = if end_wrapped > start_wrapped {
                            (start_wrapped.max(band.start), end_wrapped.min(band.end))
                        } else if band.start == 0 {
                            (0, end_wrapped.min(band.end))
                        } else {
                            (start_wrapped.max(band.start), dimension)
                        };
                        branch(
                            output,
                            size,
                            &mut rng,
                            &edges,
                            [
                                previous_offset + left,
                                band.bottom,
                                right - left,
                                top - band.bottom,
                            ],
                        )?;
                    }
                }
                cursor = next;
            }
            if top + height <= dimension {
                all_clipped = false;
            } else {
                height = dimension - top;
            }
            branch(
                output,
                size,
                &mut rng,
                &edges,
                [offset + start, top, end - start, height],
            )?;
            current.push(Band {
                start,
                end,
                bottom: top + height,
            });
            start = end;
        }
        if all_clipped {
            return Ok(());
        }
        previous_offset = offset;
        offset = rng.next(dimension)?;
        mem::swap(&mut previous, &mut current);
        current.clear();
    }
}
