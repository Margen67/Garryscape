# SPDX-License-Identifier: AGPL-3.0-or-later
"""Open a Garryscape region in Blender using Source Tools++ and Source textures."""

from __future__ import annotations

import importlib
import json
import os
import re
import shutil
import struct
import subprocess  # ruff: ignore[suspicious-subprocess-import]
import sys
from array import array
from math import pi, radians
from pathlib import Path
from typing import TYPE_CHECKING, NotRequired, TypedDict, cast

if TYPE_CHECKING:
    from collections.abc import Callable


REGION_SOURCE_SCHEMA = 49


def choose_manifest() -> Path | None:
    """Choose the region when the launcher has no adjacent manifest.

    Returns:
        The selected manifest, or None if cancelled.

    """
    from tkinter import Tk, filedialog  # ruff: ignore[import-outside-top-level]

    window = Tk()
    window.withdraw()
    try:
        selected = filedialog.askopenfilename(
            title="Open Garryscape region manifest",
            filetypes=(("Region manifest", "manifest.json"),),
        )
        return Path(selected) if selected else None
    finally:
        window.destroy()


def launch() -> None:
    """Launch Blender from a file association or ordinary Python.

    Raises:
        SystemExit: Blender could not be located.

    """
    script = Path(__file__).resolve()
    adjacent = script.with_name("manifest.json")
    manifest = Path(sys.argv[1]) if len(sys.argv) > 1 else adjacent
    if len(sys.argv) == 1 and not adjacent.is_file():
        selected = choose_manifest()
        if selected is None:
            return
        manifest = selected
    blender = shutil.which("blender")
    if steam := os.environ.get("PROGRAMFILES(X86)"):
        candidate = Path(steam) / "Steam/steamapps/common/Blender/blender.exe"
        if blender is None and candidate.is_file():
            blender = str(candidate)
    if blender is None:
        message = "Blender was not found. Install it through Steam or add it to PATH."
        raise SystemExit(message)
    command = [
        blender,
        "--factory-startup",
        "--python-exit-code",
        "1",
        "--python",
        str(script),
        "--",
        str(manifest.resolve(strict=True)),
        *sys.argv[2:],
    ]
    _ = subprocess.run(command, check=True)  # ruff: ignore[subprocess-without-shell-equals-true]


if __name__ == "__main__" and "bpy" not in sys.modules:
    launch()
    raise SystemExit

import bpy  # ruff: ignore[module-import-not-at-top-of-file]  # pyright: ignore[reportMissingModuleSource]
from mathutils import Matrix  # ruff: ignore[module-import-not-at-top-of-file]  # pyright: ignore[reportMissingModuleSource]


class Placement(TypedDict):
    """One scenery model placement in Source coordinates."""

    model: str
    position: tuple[float, float, float]
    yaw: float
    slope: NotRequired[tuple[float, float]]
    renderAlpha: NotRequired[int]
    collisionOnly: NotRequired[bool]


class TerrainModel(TypedDict):
    """A terrain model grouped by surface."""

    surfaceProp: str


class SceneryModel(TypedDict):
    """The source directory for an exported scenery model."""

    model: str
    source: str


class Scenery(TypedDict):
    """Scenery assets and their placed instances."""

    models: list[SceneryModel]
    placements: list[Placement]


class Manifest(TypedDict):
    """Fields needed to assemble one region preview."""

    region: str
    schema: int
    models: list[TerrainModel]
    scenery: Scenery


class PreviewRegion(TypedDict):
    """A region directory and its horizontal offset from the preview center."""

    id: str
    offset: tuple[float, float]


def enable_importer() -> None:
    """Use the enabled add-on or load a checkout for this Blender session.

    Raises:
        RuntimeError: Blender Source Tools++ is missing.
        ModuleNotFoundError: The add-on cannot load one of its dependencies.

    """
    if hasattr(bpy.types, "IMPORT_SCENE_OT_smd"):
        return
    if checkout := os.environ.get("BLENDER_SOURCE_TOOLS"):
        sys.path.insert(0, checkout)
    try:
        addon = importlib.import_module("io_scene_valvesource")
    except ModuleNotFoundError as error:
        if error.name != "io_scene_valvesource":
            raise
        message = "Install Blender Source Tools++ or set BLENDER_SOURCE_TOOLS to its checkout."
        raise RuntimeError(message) from error
    register = cast("Callable[[], None]", addon.register)
    register()


def vtf_image(path: Path) -> bpy.types.Image:
    """Load the largest mip of Garryscape's single-frame RGBA8888 VTF.

    Returns:
        A packed Blender image.

    Raises:
        ValueError: The file uses an unsupported VTF layout.

    """
    data = path.read_bytes()
    width, height = struct.unpack_from("<HH", data, 16)
    (frames,) = struct.unpack_from("<H", data, 24)
    (format_id,) = struct.unpack_from("<I", data, 52)
    (depth,) = struct.unpack_from("<H", data, 63)
    stride = width * 4
    size = stride * height
    if data[:4] != b"VTF\0" or format_id != 0 or frames != 1 or depth != 1 or size > len(data):
        message = f"Expected a single Garryscape RGBA8888 texture: {path}"
        raise ValueError(message)
    pixels = data[-size:]
    rows = range(height - 1, -1, -1)
    values = array(
        "f", (value / 255 for row in rows for value in pixels[row * stride : (row + 1) * stride])
    )
    image = bpy.data.images.new(path.stem, width, height, alpha=True)
    image.pixels.foreach_set(values)  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType]
    image.pack()
    return image


def terrain_material(path: Path, root: Path, vmt: dict[str, str]) -> None:
    """Restore native terrain textures and tints from the atlas material."""
    namespace = path.parents[2].name
    manifest = root / "modelsrc/regions" / path.parent.name / "manifest.json"
    surface = json.loads(manifest.read_text(encoding="utf-8"))["materials"][int(path.stem)]
    native = str(surface["texture"])
    if not (root / "materials/garryscape" / namespace / f"{native}.vtf").exists():
        native = "_white"
    vmt["basetexture"] = f"garryscape/{namespace}/{native}"
    channels = vmt["psreg_c1"].strip("[]").split()
    vmt["color2"] = " ".join(channels[:3])
    vmt["alpha"] = channels[3]


def material_for(
    path: Path,
    root: Path,
    materials: dict[tuple[str, int | None], bpy.types.Material],
    images: dict[str, bpy.types.Image],
    render_alpha: int | None,
) -> bpy.types.Material:
    """Translate the common material parameters used by Garryscape.

    Returns:
        The Blender equivalent of the Source material.

    """
    text = path.read_text(encoding="utf-8")
    key = (text, render_alpha)
    if key in materials:
        return materials[key]
    vmt = dict(re.findall(r'^\s*"\$(\w+)"\s+"([^"\n]*)"', text, re.MULTILINE))
    if text.startswith('"LUX_Custom"'):
        terrain_material(path, root, vmt)
    texture = Path(vmt["basetexture"]).name
    material = bpy.data.materials.new(f"{path.parent.name}/{path.stem}")
    materials[key] = material
    material.use_nodes = True
    material.use_backface_culling = vmt.get("nocull") != "1"
    tree = cast("bpy.types.ShaderNodeTree", material.node_tree)
    shader = cast("bpy.types.ShaderNodeBsdfPrincipled", tree.nodes.get("Principled BSDF"))
    assert shader.inputs is not None  # ruff: ignore[assert]  # Blender provides these sockets on built-in nodes.
    shader.inputs["Roughness"].default_value = 0.85
    tint = cast(
        "tuple[float, float, float]",
        tuple(map(float, vmt.get("color2", "[1 1 1]").strip("[]").split())),
    )
    alpha = float(vmt.get("alpha", "1"))
    if render_alpha is not None:
        alpha *= render_alpha / 255
    color = shader.inputs["Base Color"]
    color.default_value = (*tint, 1)
    shader.inputs["Alpha"].default_value = alpha
    if texture not in images:
        images[texture] = vtf_image(root / "materials" / (vmt["basetexture"] + ".vtf"))
    tex = cast("bpy.types.ShaderNodeTexImage", tree.nodes.new("ShaderNodeTexImage"))
    assert tex.outputs is not None  # ruff: ignore[assert]  # Blender provides these sockets on built-in nodes.
    tex.image = images[texture]
    if texture == "_palette":
        tex.interpolation = "Closest"
    mix = cast("bpy.types.ShaderNodeMixRGB", tree.nodes.new("ShaderNodeMixRGB"))
    assert mix.inputs is not None  # ruff: ignore[assert]  # Blender provides these sockets on built-in nodes.
    assert mix.outputs is not None  # ruff: ignore[assert]  # Blender provides these sockets on built-in nodes.
    mix.blend_type = "MULTIPLY"
    mix.inputs[0].default_value = 1
    mix.inputs[2].default_value = (*tint, 1)
    _ = tree.links.new(tex.outputs["Color"], mix.inputs[1])
    _ = tree.links.new(mix.outputs[0], color)
    if vmt.get("alphatest") == "1":
        threshold = cast("bpy.types.ShaderNodeMath", tree.nodes.new("ShaderNodeMath"))
        assert threshold.inputs is not None  # ruff: ignore[assert]  # Blender provides these sockets on built-in nodes.
        assert threshold.outputs is not None  # ruff: ignore[assert]  # Blender provides these sockets on built-in nodes.
        threshold.operation = "GREATER_THAN"
        threshold.inputs[1].default_value = float(vmt.get("alphatestreference", "0.01"))
        _ = tree.links.new(tex.outputs["Alpha"], threshold.inputs[0])
        _ = tree.links.new(threshold.outputs[0], shader.inputs["Alpha"])
    material.diffuse_color = (*tint, alpha)
    return material


def terrain_mapping(text: str) -> tuple[float, float, int, int]:
    """Decode terrain shader registers.

    Returns:
        Model scale, texture size and region coordinates.

    """
    registers = re.findall(r'"\$psreg_c[23]"\s+"\[([^\]]+)\]"', text)
    mapping = float(registers[0].split()[-1])
    scale, _, _, address = registers[1].split()
    ry, rx = divmod(int(address), 256)
    return mapping, float(scale), rx, ry


def terrain_uvs(mesh: bpy.types.Mesh, folder: Path) -> None:
    """Recover repeating texture coordinates from local terrain positions for Blender."""
    layer = mesh.uv_layers.active
    if layer is None:
        return
    configs: dict[int, tuple[float, float, int, int]] = {}
    for polygon in mesh.polygons:
        index = polygon.material_index
        if index not in configs:
            material = mesh.materials[index]
            if material is None:
                continue
            text = (folder / f"{material.name}.vmt").read_text(encoding="utf-8")
            if not text.startswith('"LUX_Custom"'):
                return
            configs[index] = terrain_mapping(text)
        mapping, size, rx, ry = configs[index]
        for loop in polygon.loop_indices:
            x, y, _ = cast(
                "tuple[float, float, float]",
                mesh.vertices[mesh.loops[loop].vertex_index].co,  # pyright: ignore[reportUnknownMemberType]
            )
            u = (x * mapping + 4096 + rx * 8192) / size
            v = (y * mapping + 4096 + ry * 8192) / size
            layer.data[loop].uv = (u, 1 - v)


def load_parts(
    source: Path,
    root: Path,
    materials: dict[tuple[str, int | None], bpy.types.Material],
    images: dict[str, bpy.types.Image],
    render_alpha: int | None,
) -> list[tuple[bpy.types.Mesh, Matrix]]:
    """Read static bodies, or a single visible pose for an animated asset.

    Returns:
        Imported meshes and their alignment in Source coordinates.

    Raises:
        RuntimeError: The QC is invalid or no mesh could be imported.

    """
    scene = cast("bpy.types.Scene", bpy.context.scene)
    qc = (source / "model.qc").read_text(encoding="utf-8")
    materials_dir = re.search(r'^\$cdmaterials "([^"]+)"', qc, re.MULTILINE)
    if materials_dir is None:
        message = f"No material directory in {source / 'model.qc'}"
        raise RuntimeError(message)
    folder = root / "materials" / materials_dir[1]
    bodies = re.findall(r'^\$body \S+ "([^"]+\.dmx)"', qc, re.MULTILINE)
    animated = any(body in {"animation.dmx", "reference_static.dmx"} for body in bodies)
    turn = Matrix.Identity(4) if animated else Matrix.Rotation(pi / 2, 4, "Z")
    if not bodies or "$bodygroup pose" in qc:
        pose = re.search(r'^studio "([^"]+\.dmx)"', qc, re.MULTILINE)
        if pose is None:
            message = f"No render meshes in {source / 'model.qc'}"
            raise RuntimeError(message)
        bodies.append(pose[1])
        turn = Matrix.Identity(4)  # Animated poses are already in compiled axes.
    parts: list[tuple[bpy.types.Mesh, Matrix]] = []
    for body in bodies:
        before = set(scene.objects)
        status = bpy.ops.import_scene.smd(  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType, reportUnknownVariableType]
            filepath=str(source / body), createCollections=False, doAnim=False
        )
        imported = set(scene.objects) - before
        meshes = [obj for obj in imported if obj.type == "MESH"]
        if status != {"FINISHED"} or not meshes:
            message = f"No mesh imported from {source / body}"
            raise RuntimeError(message)
        for obj in meshes:
            if folder.parent.name == "regions":
                terrain_uvs(cast("bpy.types.Mesh", obj.data), folder)
            for slot in obj.material_slots:
                slot.material = material_for(
                    folder / f"{slot.name}.vmt", root, materials, images, render_alpha
                )
            parts.append((cast("bpy.types.Mesh", obj.data), turn @ obj.matrix_world))
        for obj in imported:
            bpy.data.objects.remove(obj, do_unlink=True)
    return parts


def transform(placement: Placement) -> Matrix:
    """Apply Source yaw, pitch and roll and then translate to the map tile.

    Returns:
        The placement transform in Source coordinates.

    """
    pitch, roll = map(radians, placement.get("slope", (0, 0)))
    return (
        Matrix.Translation(placement["position"])
        @ Matrix.Rotation(radians(placement["yaw"]), 4, "Z")
        @ Matrix.Rotation(pitch, 4, "Y")
        @ Matrix.Rotation(roll, 4, "X")
    )


def frame_preview(extent: float) -> None:
    """Frame the selected region and its neighbors in the saved viewport."""
    distance = 100 + extent * 0.0254 * 2.5
    for screen in bpy.data.screens:
        for area in screen.areas:
            if isinstance(viewport := area.spaces.active, bpy.types.SpaceView3D):
                viewport.shading.type = "MATERIAL"
                viewport.clip_end = max(2000, distance * 4)
                if view := viewport.region_3d:
                    view.view_location = (0, 0, 1)
                    view.view_distance = distance


def main() -> None:  # ruff: ignore[complex-structure, too-many-locals]
    """Import the selected preview and save its Blender scene."""
    args = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    manifest = (Path(args[0]) if args else Path(__file__).with_name("manifest.json")).resolve(
        strict=True
    )
    region = manifest.parent
    anchor = cast("Manifest", json.loads(manifest.read_text(encoding="utf-8")))
    root = region.parents[2 if anchor["schema"] >= REGION_SOURCE_SCHEMA else 1]
    index = region / "preview_regions.json"
    regions = (
        cast("list[PreviewRegion]", json.loads(index.read_text(encoding="utf-8")))
        if manifest.name == "manifest.json" and index.is_file()
        else [PreviewRegion(id=anchor["region"], offset=(0, 0))]
    )
    enable_importer()
    scene = cast("bpy.types.Scene", bpy.context.scene)
    if (eevee := scene.eevee) is not None:
        eevee.taa_samples = 1
        eevee.taa_render_samples = 1
        eevee.use_taa_reprojection = False
    if not bpy.data.filepath and {obj.name for obj in scene.objects} == {"Camera", "Cube", "Light"}:
        for obj in tuple(scene.objects):
            bpy.data.objects.remove(obj, do_unlink=True)
    materials: dict[tuple[str, int | None], bpy.types.Material] = {}
    images: dict[str, bpy.types.Image] = {}
    parts: dict[tuple[Path, int | None], list[tuple[bpy.types.Mesh, Matrix]]] = {}

    def place(
        collection: bpy.types.Collection,
        source: Path,
        name: str,
        matrix: Matrix,
        render_alpha: int | None = None,
    ) -> None:
        key = (source, render_alpha)
        if key not in parts:
            parts[key] = load_parts(source, root, materials, images, render_alpha)
        for mesh, alignment in parts[key]:
            obj = bpy.data.objects.new(name, mesh)
            collection.objects.link(obj)
            obj.matrix_world = matrix @ alignment

    unit = Matrix.Scale(0.0254, 4)
    extent = 0.0
    for entry in regions:
        region_id = entry["id"]
        source_x, source_y = entry["offset"]
        extent = max(extent, abs(source_x), abs(source_y))
        folder = region if region_id == anchor["region"] else region.parent / region_id
        data = (
            anchor
            if folder == region
            else cast(
                "Manifest", json.loads((folder / "manifest.json").read_text(encoding="utf-8"))
            )
        )
        collection = bpy.data.collections.new(f"Garryscape {region_id}")
        origin = unit @ Matrix.Translation((source_x, source_y, 0))
        for terrain in data["models"]:
            prop = terrain["surfaceProp"]
            place(collection, folder / "source" / prop, prop, origin)
        scenery = data["scenery"]
        sources = {asset["model"]: root / asset["source"] for asset in scenery["models"]}
        for placement in scenery["placements"]:
            if placement.get("collisionOnly"):
                continue
            model = placement["model"]
            place(
                collection,
                sources[model],
                Path(model).with_suffix("").as_posix(),
                origin @ transform(placement),
                placement.get("renderAlpha"),
            )
        scene.collection.children.link(collection)
    cast("bpy.types.ViewLayer", bpy.context.view_layer).update()
    frame_preview(extent)

    destination = (
        Path(args[1]).resolve()
        if len(args) > 1
        else region / "preview" / f"{anchor['region']}.blend"
    )
    destination.parent.mkdir(parents=True, exist_ok=True)
    _ = bpy.ops.wm.save_as_mainfile(filepath=str(destination))


if __name__ == "__main__":
    main()
