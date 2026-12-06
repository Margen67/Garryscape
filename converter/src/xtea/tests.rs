// SPDX-License-Identifier: AGPL-3.0-or-later
//! XTEA regression checks.

use super::decrypt;

/// Check a known 32-round vector and preserve the incomplete trailing block.
#[test]
fn known_ciphertext_with_partial_tail() {
    let mut encrypted = [0xde, 0xe9, 0xd4, 0xd8, 0xf7, 0x13, 0x1e, 0xd9, 0x8a, 0x5b];
    decrypt(&mut encrypted, [0; 4]);
    assert_eq!(encrypted, [0, 0, 0, 0, 0, 0, 0, 0, 0x8a, 0x5b]);
}
