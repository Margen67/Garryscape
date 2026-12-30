# ruff: file-ignore[implicit-namespace-package]
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Build Garryscape's static terrain LUX shaders and VCS files with Python 3.14+."""

import subprocess  # ruff: ignore[suspicious-subprocess-import] - invoke DXC directly without a shell
import sys
import tempfile
import zlib
from pathlib import Path
from struct import pack

from compression import zstd

src, game = map(Path, sys.argv[1:])
dest = game / "shaders/dxc"
dest.mkdir(parents=True, exist_ok=True)


def vcs(code: bytes, statics: int, dynamics: int) -> bytes:
    """Pack DXIL permutations into the DX12 VCS v7 container.

    Returns:
        Compressed shader bytes.

    """
    # LUX selects permutations even though rigid terrain needs one program.
    # All static aliases share Zstandard blocks of dynamic records.
    block = bytearray()
    per_block = 120000 // (len(code) + 8)
    for start in range(0, dynamics, per_block):
        data = zstd.compress(  # pyright: ignore[reportUnknownMemberType]
            b"".join(
                pack("<II", i, len(code)) + code
                for i in range(start, min(start + per_block, dynamics))
            )
        )
        block += pack("<I", 0xC0000000 | len(data)) + data
    block += bytes([255]) * 4
    aliases = b"".join(pack("<II", i, 0) for i in range(1, statics))
    start = 52 + len(aliases)
    return (
        pack(
            "<12I",
            7,
            statics * dynamics,
            dynamics,
            0,
            0,
            2,
            zlib.crc32(code),
            0,
            start,
            0xFFFFFFFF,
            start + len(block),
            statics - 1,
        )
        + aliases
        + bytes(4)
        + block
    )


def compile_shader(stage: str, name: str, *, projected: bool = False) -> None:
    """Compile one SM6.4 program and ship only the compressed VCS."""
    source = src / f"gs_grid2_{stage}64.hlsl"
    profile = f"{stage}_6_4"
    with tempfile.TemporaryDirectory() as scratch:
        dxil = Path(scratch) / "shader.dxil"
        args = ["dxc", "-T", profile, "-E", "main", "-O3", "-Qstrip_debug", "-Qstrip_reflect"]
        if projected:
            args.extend(["-D", "PROJECTED=1"])
        _ = subprocess.run([*args, "-Fo", dxil, source], check=True)  # ruff: ignore[subprocess-without-shell-equals-true]
        permutations = (1024, 32) if stage == "vs" else (3072, 2)
        _ = (dest / f"{name}.vcs").write_bytes(vcs(dxil.read_bytes(), *permutations))


compile_shader("vs", "gs_grid2_vs64")
compile_shader("ps", "gs_grid2_ps64")
compile_shader("ps", "gs_grid2_flash_ps64", projected=True)
