# SPDX-License-Identifier: AGPL-3.0-or-later
"""Open the Source-matched glTF in Blender and frame the imported model."""

from __future__ import annotations

import sys
from pathlib import Path
from typing import cast

try:
    import bpy  # pyright: ignore[reportMissingModuleSource]  # Blender supplies bpy at runtime.
except ModuleNotFoundError as error:
    if error.name != "bpy":
        raise

    import os
    import shutil
    import subprocess  # ruff: ignore[suspicious-subprocess-import]

    blender = shutil.which("blender")
    steam_root = os.environ.get("PROGRAMFILES(X86)")
    if blender is None and steam_root:
        steam_blender = Path(steam_root) / "Steam/steamapps/common/Blender/blender.exe"
        if steam_blender.is_file():
            blender = str(steam_blender)
    if blender is None:
        msg = "Blender was not found. Add it to PATH or run this script inside Blender."
        raise SystemExit(msg) from None

    arguments = sys.argv[1:]
    if len(arguments) != 1:
        msg = "Usage: python tools/open_in_blender.py path/to/region.gltf"
        raise SystemExit(msg) from None
    script = Path(__file__).resolve()
    preview_path = Path(arguments[0]).resolve(strict=True)
    result = subprocess.run(  # ruff: ignore[subprocess-without-shell-equals-true]
        [blender, "--python-exit-code", "1", "--python", str(script), "--", str(preview_path)],
        check=False,
    )
    raise SystemExit(result.returncode) from None

arguments = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
if len(arguments) == 1:
    path = Path(arguments[0]).resolve(strict=True)
else:
    paths = list(Path.cwd().glob("*.gltf"))
    if len(paths) != 1:
        msg = "Pass the region glTF after -- or run Blender from the preview directory."
        raise RuntimeError(msg)
    path = paths[0]
startup_types = {"Camera": "CAMERA", "Cube": "MESH", "Light": "LIGHT"}
scene = cast("bpy.types.Scene | None", bpy.context.scene)
if scene is not None and (eevee := scene.eevee) is not None:
    eevee.taa_samples = 1
    eevee.use_taa_reprojection = False
startup_objects = tuple(scene.objects) if scene is not None else ()
clear_startup_scene = (
    not bpy.data.filepath
    and {obj.name: obj.type for obj in startup_objects} == startup_types
    and all(
        obj.data is not None and obj.data.name == obj.name and len(obj.users_scene) == 1
        for obj in startup_objects
    )
)
before = set(bpy.data.objects)
bpy.ops.import_scene.gltf(filepath=str(path))
objects = [o for o in bpy.data.objects if o not in before]
if clear_startup_scene and any(obj.type == "MESH" for obj in objects):
    for obj in startup_objects:
        bpy.data.objects.remove(obj, do_unlink=True)

for obj in bpy.context.selected_objects:
    obj.select_set(state=False)
for obj in objects:
    obj.select_set(state=True)
view_layer = cast("bpy.types.ViewLayer | None", bpy.context.view_layer)
if objects and view_layer is not None:
    view_layer.objects.active = objects[0]
screen = cast("bpy.types.Screen | None", bpy.context.screen)
if not bpy.app.background and screen is not None:
    for area in screen.areas:
        space = area.spaces.active
        if isinstance(space, bpy.types.SpaceView3D):
            space.shading.type = "MATERIAL"
            region = next((r for r in area.regions if r.type == "WINDOW"), None)
            if region:
                # The Blender stubs leave the override keyword arguments untyped.
                with bpy.context.temp_override(area=area, region=region):  # pyright: ignore[reportUnknownMemberType]
                    bpy.ops.view3d.view_selected(use_all_regions=False)

# This status is visible when Blender is launched from a terminal.
print(  # ruff: ignore[print]
    "Garryscape: imported original triangles and UVs with native repeating textures",
)
