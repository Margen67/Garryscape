// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lower the published mount rules and Source-specific recipes before compilation.
// Feature gates are necessary to check all nightly opt-in lints. These two
// diagnostics prohibit the very gates that activate those requested checks.
#![allow(
    unstable_features,
    internal_features,
    reason = "enable nightly lint checks"
)]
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
use std::{env, io, process::Command};

#[allow(
    clippy::print_stdout,
    reason = "Cargo build scripts communicate through stdout"
)]
fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=../tools/overrides.py");
    println!("cargo:rerun-if-changed=../overrides/2009scape");
    println!("cargo:rerun-if-env-changed=GARRYSCAPE_RULES");
    let mut command = Command::new(if cfg!(windows) { "python" } else { "python3" });
    let output =
        env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("Cargo output directory missing"))?;
    let _args = command.arg("../tools/overrides.py").arg(output);
    if let Some(path) = env::var_os("GARRYSCAPE_RULES") {
        println!("cargo:rerun-if-changed={}", path.to_string_lossy());
        let _path = command.arg(path);
    }
    if !command.status()?.success() {
        return Err(io::Error::other("Failed to compile Revision 530 overrides"));
    }
    Ok(())
}
