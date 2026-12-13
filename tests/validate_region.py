#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Independent structural checks on a real converted region (no game assets bundled)."""

import json
import math
import re
import struct
import sys
import zlib
from pathlib import Path
from typing import cast

Point = tuple[float, float, float]
Face = tuple[int, int, int]


def parse_dmx(
    path: Path, max_triangles: int | None, face_materials: list[str] | None = None
) -> tuple[set[str], list[Point], list[Face]]:
    """Validate DMX element references and return their IDs.

    Returns:
        The element IDs, source mesh positions, and triangle indices.

    """
    text = path.read_text(encoding="utf-8")
    assert text.startswith("<!-- dmx encoding keyvalues2 1 format model 1 -->")
    tokens = re.findall(r'"(?:\\.|[^"\\])*"|[{}\[\],]', text)
    it = iter(tokens)
    elements: dict[str, tuple[str, dict[str, tuple[str, str | list[str]]]]] = {}
    for kind in it:
        assert next(it) == "{"
        fields: dict[str, tuple[str, str | list[str]]] = {}
        while (key := next(it)) != "}":
            field_type, field_value = next(it), next(it)
            value: str | list[str]
            if field_value == "[":
                parts: list[str] = []
                while (part := next(it)) != "]":
                    if part != ",":
                        parts.append(part.strip('"'))
                value = parts
            else:
                value = field_value.strip('"')
            fields[key.strip('"')] = (field_type.strip('"'), value)
        uid = fields["id"][1]
        assert isinstance(uid, str)
        assert uid not in elements, "duplicate element id"
        elements[uid] = (kind.strip('"'), fields)
    positions: list[Point] = []
    faces: list[Face] = []
    for kind, fields in elements.values():
        for field_type, value in fields.values():
            if field_type == "element":
                assert isinstance(value, str)
                assert value in elements, ("missing reference", value)
            if field_type == "element_array":
                assert len(value) % 2 == 0
                assert all(
                    value[i] == "element" and value[i + 1] in elements
                    for i in range(0, len(value), 2)
                )
        if kind == "DmeVertexData":
            coords = fields["positions"][1]
            assert isinstance(coords, list)
            for point in coords:
                x, y, z = map(float, point.split())
                positions.append((x, y, z))
            count = len(coords)
            assert count > 0
            if max_triangles is not None:
                assert count <= 3 * max_triangles
            for name in ("normals", "textureCoordinates", "jointWeights", "jointIndices"):
                assert len(fields[name][1]) == count
            for name in ("positionsIndices", "normalsIndices", "textureCoordinatesIndices"):
                assert list(map(int, fields[name][1])) == list(range(count))
            assert set(fields["jointIndices"][1]) == {"0"}
            assert set(fields["jointWeights"][1]) == {"1"}
        if kind == "DmeFaceSet":
            indices = list(map(int, fields["faces"][1]))
            assert len(indices) % 4 == 0
            assert all(indices[i] == -1 for i in range(3, len(indices), 4))
            faces.extend(
                (indices[i], indices[i + 1], indices[i + 2]) for i in range(0, len(indices), 4)
            )
            if face_materials is not None:
                material = fields["material"][1]
                assert isinstance(material, str)
                name = elements[material][1]["mtlName"][1]
                assert isinstance(name, str)
                face_materials.extend([name] * (len(indices) // 4))
    assert all(0 <= index < len(positions) for face in faces for index in face)
    assert sum(kind == "DmeMesh" for kind, _ in elements.values()) == 1
    return set(elements), positions, faces


def projected_area(vertices: list[Point], faces: list[Face]) -> float:
    """Measure triangle area in the horizontal plane.

    Returns:
        Twice the sum of the projected triangle areas.

    """
    area = 0.0
    for a, b, c in faces:
        ax, ay, _ = vertices[a]
        bx, by, _ = vertices[b]
        cx, cy, _ = vertices[c]
        area += abs((bx - ax) * (cy - ay) - (by - ay) * (cx - ax))
    return area


def validate_vtf(path: Path) -> tuple[int, int, int]:
    """Validate the header, mip chain and repeating sampling flags.

    Returns:
        Width, height and CRC32 of the original pixels.

    """
    data = path.read_bytes()
    assert data[:4] == b"VTF\0"
    assert struct.unpack_from("<II", data, 4) == (7, 4)
    (header_size,) = struct.unpack_from("<I", data, 12)
    assert header_size == 88
    width, height = struct.unpack_from("<HH", data, 16)
    assert width >= 1
    assert height >= 1
    assert width & (width - 1) == height & (height - 1) == 0
    (flags,) = struct.unpack_from("<I", data, 20)
    assert flags & 0x0C == 0, "native textures need repeating UVs"
    assert flags & 0x200, "texture quality settings must keep the original size"
    assert struct.unpack_from("<I", data, 68) == (1,)
    assert data[80:84] == b"\x30\x00\x00\x00"
    assert struct.unpack_from("<I", data, 84) == (header_size,)
    assert data[56] == max(width, height).bit_length()
    assert len(data) == header_size + sum(
        4 * max(width >> i, 1) * max(height >> i, 1) for i in range(data[56])
    )
    return width, height, zlib.crc32(data[-width * height * 4 :])


def compiled_positions(path: Path) -> list[tuple[float, float, float]]:
    """Read LOD zero positions from the compiled model's VVD companion.

    Returns:
        Model-space positions rounded to one hundredth of a Source unit.

    """
    data = path.read_bytes()
    assert data.startswith(b"IDSV")
    count = struct.unpack_from("<I", data, 16)[0]
    vertices = struct.unpack_from("<I", data, 56)[0]
    return [
        (round(x, 2), round(y, 2), round(z, 2))
        for x, y, z in (
            struct.unpack_from("<fff", data, vertices + index * 48 + 16) for index in range(count)
        )
    ]


def compiled_hulls(data: bytes) -> list[list[Point]]:
    """Read convex hull points from StudioMDL's VPHY compact ledge tree.

    Returns:
        Hull vertices converted from IVP meters to Source model coordinates.

    """
    header_size, _, solids, _ = struct.unpack_from("<4I", data)
    assert solids == 1
    (solid_bytes,) = struct.unpack_from("<I", data, header_size)
    solid = header_size + 4
    limit = solid + solid_bytes
    assert data[solid : solid + 4] == b"VPHY"
    surface = solid + 28
    (root,) = struct.unpack_from("<i", data, surface + 32)
    nodes = [surface + root]
    visited: set[int] = set()
    hulls: list[list[Point]] = []
    while nodes:
        node = nodes.pop()
        assert node not in visited
        visited.add(node)
        assert surface <= node <= limit - 28
        right, leaf = struct.unpack_from("<2i", data, node)
        if right:
            nodes.extend((node + 28, node + right))
            continue
        assert leaf
        ledge = node + leaf
        assert surface <= ledge <= limit - 16
        (vertex_offset,) = struct.unpack_from("<i", data, ledge)
        (triangle_count,) = struct.unpack_from("<H", data, ledge + 12)
        assert ledge + 16 + triangle_count * 16 <= limit
        indices = {
            struct.unpack_from("<H", data, ledge + 20 + triangle * 16 + edge * 4)[0]
            for triangle in range(triangle_count)
            for edge in range(3)
        }
        points: list[Point] = []
        for index in indices:
            position = ledge + vertex_offset + index * 16
            assert surface <= position <= limit - 12
            x, y, z = struct.unpack_from("<3f", data, position)
            points.append((x / 0.0254, z / 0.0254, -y / 0.0254))
        assert points
        hulls.append(points)
    return hulls


def validate_undersides(data: bytes, expected: list[list[Point]]) -> None:
    """Check that each ceiling kept all its lower corners on one baked plane."""
    if not expected:
        return
    hulls = [
        [(x, y, z) for x, y, z in points if math.isclose(z, floor, abs_tol=0.01)]
        for points in compiled_hulls(data)
        if (floor := min(z for _, _, z in points)) < max(z for _, _, z in points)
    ]
    for corners in expected:
        assert any(
            len(bottom) == len(corners)
            and all(any(math.dist(point, target) <= 0.01 for point in bottom) for target in corners)
            for bottom in hulls
        ), f"Compiled ceiling lost its flat underside near {corners[0]}"


def validate(root: str | Path) -> None:
    """Validate a converted region against its manifest and format invariants.

    Raises:
        RuntimeError: If Python assertions are disabled.

    """
    if not __debug__:
        msg = "Run the region validator with assertions enabled."
        raise RuntimeError(msg)
    root = Path(root)
    manifest = json.loads((root / "manifest.json").read_text())
    namespace, region = manifest["namespace"], manifest["region"]
    skip_collision = manifest.get("skipCollision", False)
    terrain_only = manifest.get("terrainOnly", False)
    water_volumes = manifest["waterVolumes"]
    assert bool(water_volumes) == (
        not skip_collision and not terrain_only and manifest["waterTriangles"] > 0
    )
    namespace_root = root.parents[2]
    assert len(manifest["trianglesPerFloor"]) == 4
    assert manifest["trianglesPerFloor"][0] > 0
    max_triangles = manifest.get("maxTriangles", 2400)
    model_root = f"models/garryscape/{namespace}/regions/{region}"
    mapping = json.loads(
        (Path(__file__).resolve().parents[1] / "overrides/2009scape/textures.json").read_text()
    )
    liquids = {"water", "slime"}
    liquid_material_ids = {
        str(index) for index in manifest["materialIds"] if manifest["materials"][index]["water"]
    }
    expected_surfaces: set[str] = set()
    for index in manifest["materialIds"]:
        surface = manifest["materials"][index]
        prop = mapping.get(str(surface["texture"]), "concrete")
        expected_surfaces.add(surface.get("liquid", prop))
    assert {entry["surfaceProp"] for entry in manifest["models"]} == expected_surfaces
    for volume in water_volumes:
        top = volume["surface"]
        bottom = volume["bottom"]
        assert 3 <= len(top) <= 126
        assert len({point[2] for point in top}) == 1
        assert bottom == math.floor(bottom)
        assert bottom < top[0][2]
        assert volume["liquid"] in expected_surfaces & liquids
    if region == "48_48" and water_volumes:
        assert len(water_volumes) == 2
    if bounds := manifest["waterBounds"]:
        mins, maxs = bounds
        assert all(lo < hi for lo, hi in zip(mins, maxs, strict=True))
        assert mins[2] == math.floor(mins[2])
    compiled = (root / "compiled.json").is_file() and (root / "compiled.json").read_bytes() == (
        root / "complete.json"
    ).read_bytes()
    collision_triangles = 0
    ground_hulls = 0
    ceiling_hulls = 0
    collision_vertices = 0
    collision_faces = 0
    terrain_vertices: list[Point] = []
    render_triangles = 0
    for model in manifest["models"]:
        prop = model["surfaceProp"]
        assert model["model"] == f"{model_root}/{prop}.mdl"
        source = root / "source" / prop
        paths = sorted(source.glob("reference_*.dmx"))
        ids: set[str] = set()
        solid_area = 0.0
        solid_triangles = 0
        for path in paths:
            face_materials: list[str] = []
            group, points, faces = parse_dmx(path, max_triangles, face_materials)
            terrain_vertices.extend(points)
            render_triangles += len(faces)
            assert len(faces) <= max_triangles
            solid_faces = [
                face
                for face, material in zip(faces, face_materials, strict=True)
                if material not in liquid_material_ids
            ]
            solid_triangles += len(solid_faces)
            solid_area += projected_area(points, solid_faces)
            assert not ids.intersection(group), "DMX bodies share UUIDs within a model"
            ids.update(group)
        qc = (source / "model.qc").read_text()
        assert model["solid"] == (not skip_collision and solid_triangles > 0)
        assert (f"$surfaceprop {prop}\n" in qc) == model["solid"]
        underside_paths = sorted(source.glob("underside_*.dmx"))
        for underside_path in underside_paths:
            group, _, faces = parse_dmx(underside_path, max_triangles)
            assert faces
            assert not ids.intersection(group)
            ids.update(group)
        assert len(re.findall(r"^\$body ", qc, re.MULTILINE)) == len(paths) + len(underside_paths)
        mdl = namespace_root / model["model"]
        physics = mdl.with_suffix(".phy")
        if not model["solid"]:
            assert "$collisionmodel" not in qc
            assert not (source / "collision.dmx").exists()
            if compiled:
                assert not physics.exists()
            if compiled and bounds and solid_triangles == 0:
                positions = compiled_positions(mdl.with_suffix(".vvd"))
                axes = list(zip(*positions, strict=True))
                mins, maxs = bounds
                assert all(round(mins[axis], 2) <= min(axes[axis]) for axis in range(3))
                assert all(round(maxs[axis], 2) >= max(axes[axis]) for axis in range(3))
        else:
            collision_triangles += solid_triangles
            assert '$collisionmodel "collision.dmx"' in qc
            pieces = re.search(r"(?m)^\s*\$maxconvexpieces (\d+)$", qc)
            assert pieces
            count = int(pieces[1])
            _, vertices, faces = parse_dmx(source / "collision.dmx", count * 8)
            collision_vertices += len(vertices)
            collision_faces += len(faces)
            face_index = 0
            vertex_index = 0
            top_faces: list[Face] = []
            top_vertices: set[Point] = set()
            undersides: list[list[Point]] = []
            for _ in range(count):
                top, bottom, next_corner = faces[face_index]
                span = bottom - top
                assert top == vertex_index
                assert next_corner == top + 1
                assert 3 <= span <= 12
                top_end = face_index + span - 1
                top_faces.extend(faces[face_index + 1 : top_end])
                corners = vertices[top:bottom]
                top_vertices.update((round(-y, 2), round(x, 2), round(z, 2)) for x, y, z in corners)
                if top_end < len(faces) and faces[top_end][0] == bottom:
                    ceiling_hulls += 1
                    bottom_corners = vertices[bottom : bottom + span]
                    heights = [z for _, _, z in corners]
                    lowest, highest = min(heights), max(heights)
                    underside = min(lowest, highest - 0.5)
                    for (x, y, _), (bx, by, bz) in zip(corners, bottom_corners, strict=True):
                        assert (bx, by) == (x, y)
                        assert math.isclose(bz, underside, abs_tol=0.001)
                    undersides.append([(-y, x, z) for x, y, z in bottom_corners])
                    face_index = top_end + span - 2
                    vertex_index = bottom + span
                else:
                    ground_hulls += 1
                    bx, by, bz = vertices[bottom]
                    for actual, axis in zip(
                        (bx, by, bz + 8), zip(*corners, strict=True), strict=True
                    ):
                        assert math.isclose(actual, sum(axis) / span, abs_tol=0.001)
                    face_index = top_end
                    vertex_index = bottom + 1
            assert face_index == len(faces)
            assert vertex_index == len(vertices)
            assert math.isclose(projected_area(vertices, top_faces), solid_area, rel_tol=1e-6)
            if compiled:
                positions = compiled_positions(mdl.with_suffix(".vvd"))
                assert top_vertices.issubset(positions), f"{prop} collision is misaligned"
                phy_data = physics.read_bytes()
                validate_undersides(phy_data, undersides)
                mdl_data = mdl.read_bytes()
                size, _, solids, checksum = struct.unpack_from("<4I", phy_data)
                assert size == 16
                assert solids == 1
                assert checksum == struct.unpack_from("<I", mdl_data, 8)[0]
                assert f"Model has {count} convex sub-parts" in (source / "compile.log").read_text()
    assert manifest["collisionDmx"] == {
        "vertices": collision_vertices,
        "triangles": collision_faces,
    }
    assert manifest["collision"] == bool(collision_triangles)
    assert 0 <= collision_triangles <= manifest["triangles"]
    if region == "50_50" and not skip_collision:
        assert collision_triangles == manifest["triangles"] - manifest["waterTriangles"]
        assert ground_hulls > 0
        assert ceiling_hulls > 0
    materials = namespace_root / f"materials/models/garryscape/{namespace}/regions/{region}"
    textures = namespace_root / f"materials/garryscape/{namespace}"
    source_textures = {
        name: validate_vtf(textures / f"{name}.vtf") for name in manifest["sourceTextures"]
    }
    assert len(source_textures) == manifest["textureCount"]
    for index in manifest["materialIds"]:
        surface = manifest["materials"][index]
        vmt = (materials / f"{index}.vmt").read_text()
        if surface["water"]:
            assert vmt.startswith('"screenspace_general_8tex"\n')
            base = f'"$basetexture" "garryscape/{namespace}/{surface["texture"]}"'
            assert base in vmt
            assert f'"$texture2" "garryscape/{namespace}/_water_noise"' in vmt
            assert '"$alphablend" "1"' in vmt
            assert '"$alpha_blend" "1"' in vmt
            assert '"$depthtest" "1"' in vmt
            assert '"$texture1" "_rt_ResolvedFullFrameDepth"' in vmt
            assert '"$vertexnormal" "1"' in vmt
            stock_vmt = (materials / f"{index}_stock.vmt").read_text()
            assert stock_vmt.startswith('"VertexLitGeneric"\n')
            assert '"$translucent" "1"' in stock_vmt
            assert base in stock_vmt
            volume = (textures / "_water_noise.vtf").read_bytes()
            assert struct.unpack_from("<HH", volume, 16) == (64, 64)
            assert struct.unpack_from("<H", volume, 63) == (64,)
            assert len(volume) == 88 + 64**3 * 4
        else:
            assert vmt.startswith('"VertexLitGeneric"\n')
        assert vmt.endswith("}\n")
        assert "\n\n" not in vmt
        prop = mapping.get(str(surface["texture"]), "concrete")
        prop = surface.get("liquid", prop)
        if skip_collision or surface["water"]:
            assert '"$surfaceprop"' not in vmt
        else:
            assert f'"$surfaceprop" "{prop}"' in vmt
        if surface["water"]:
            assert 0 < surface["tint"][3] < 1
            continue
        assert ('"$color2"' in vmt) == (surface["tint"][:3] != [1, 1, 1])
        match = re.search(r'"\$basetexture" "([^"]+)"', vmt)
        assert match
        texture_path = Path(match[1])
        assert texture_path.parent.as_posix() == f"garryscape/{namespace}"
        assert texture_path.name == (
            str(surface["texture"]) if surface["texture"] >= 0 else "_white"
        )
        if texture_path.name == "_white":
            assert source_textures["_white"] == (1, 1, zlib.crc32(bytes([255] * 4)))
    scenery = manifest["scenery"]
    if terrain_only:
        assert all(not value for value in scenery.values())
    scenery_models = {model["model"]: model for model in scenery["models"]}
    collision_models = json.loads(
        (Path(__file__).resolve().parents[1] / "overrides/2009scape/models.json").read_text()
    )
    assert len(scenery_models) == len(scenery["models"])
    if manifest["schema"] >= 53:
        labels = scenery["modelLabels"]
        original_models = {
            int(Path(path).parent.name)
            for path in scenery_models
            if Path(path).parent.name.isdecimal()
        }
        assert {label[0] for label in labels} == original_models
        assert len({(label[0], tuple(label[1])) for label in labels}) == len(labels)
        assert all(label[2] for label in labels)
    if skip_collision:
        assert not scenery["ladders"]
        assert all(not model["solid"] for model in scenery_models.values())
        assert all(placement.get("ladder") is None for placement in scenery["placements"])
    solid_batches: list[tuple[Path, Path]] = []
    for placement in scenery["placements"]:
        model = scenery_models[placement["model"]]
        path = Path(model["model"])
        if path.parent.as_posix() == model_root:
            assert placement["solid"] == model["solid"]
            assert not placement.get("collisionOnly") or placement["solid"]
            assert placement["position"] == [0, 0, 0]
            assert placement["yaw"] == 0
            assert placement["slope"] == [0, 0]
            assert model.get("animation") is None
            assert placement.get("ladder") is None
            assert len(model["materials"]) <= 64
            if placement["solid"]:
                kind = "passable" if placement["passableToPlayers"] else "solid"
                assert path.name.startswith(f"{kind}_{model['surfaceProp']}_")
                solid_batches.append((namespace_root / model["source"], path))
        else:
            assert not placement["solid"]
            assert not placement.get("collisionOnly")
    placed_models = {placement["model"] for placement in scenery["placements"]}
    for model in scenery_models.values():
        path = Path(model["model"])
        batched = path.name.startswith(("nonsolid_", "solid_", "passable_"))
        if batched:
            assert path.parent.as_posix() == model_root
        else:
            assert path.parent.parent.as_posix() == f"models/garryscape/{namespace}/models"
        source = namespace_root / model["source"]
        batch_only = model.get("batchOnly", False)
        assert (source / "model.qc").is_file() != batch_only
        if batch_only:
            assert model["model"] not in placed_models
            assert not list(source.glob("*.dmx"))
            assert (source / "asset.json").is_file()
        assert (source / "collision.dmx").is_file() == model["solid"]
        if not batched and model["solid"]:
            assert "-preview-" in source.name
        catalog_file = model.get("materialCatalog")
        catalog = (
            cast("dict[str, str]", json.loads((namespace_root / catalog_file).read_text()))
            if catalog_file
            else {}
        )
        for material_path in model["materials"]:
            material_file = namespace_root / material_path
            if model["model"] in placed_models:
                assert material_file.is_file()
            material = (
                material_file.read_text()
                if material_file.is_file()
                else catalog[material_file.stem]
            )
            if model["surfaceProp"] != "none":
                assert f'"$surfaceprop" "{model["surfaceProp"]}"' in material
            else:
                assert '"$surfaceprop"' not in material
        if model["solid"]:
            _, vertices, faces = parse_dmx(source / "collision.dmx", None if batched else 10_000)
            if not batched:
                assert len(vertices) <= 20_000
                assert len(faces) <= 10_000
            config = collision_models.get(path.parent.name, {})
            if config.get("complexity") == "profile":
                budget = config["maxPieces"]
                assert len(vertices) <= 16 * budget
                assert len(faces) <= 28 * budget
        if model.get("animation") is not None:
            qc = (source / "model.qc").read_text()
            assert str(model["animation"]).isdigit()
            if (source / "animation.dmx").is_file():
                animation = (source / "animation.dmx").read_text()
                assert '"animationList" "element"' in animation
                assert "blockname idle" in qc
                assert not list(source.glob("pose_*.dmx"))
                if compiled and model["model"] in placed_models:
                    duration = re.search(r'"durationTime" "int" "(\d+)"', animation)
                    assert duration
                    frames = int(duration[1]) // 200 + 1
                    assert f"({frames} frames)" in (source / "compile.log").read_text()
            else:
                assert "AE_CL_BODYGROUP_SET_VALUE" in qc
                expected_native_poses = {1017: 9, 1726: 16, 477: 32, 9642: 32}
                if (expected := expected_native_poses.get(model["animation"])) is not None:
                    assert qc.count("AE_CL_BODYGROUP_SET_VALUE") == expected, source
                sequence = re.search(r'^\$sequence idle "(pose_\d+\.dmx)"', qc, re.MULTILINE)
                assert sequence
                assert (source / sequence[1]).is_file()
                assert "fps 50 numframes " in qc
        if compiled and model["model"] in placed_models:
            model_path = namespace_root / path
            assert model_path.is_file()
            phy = namespace_root / path.with_suffix(".phy")
            assert phy.is_file() == model["solid"]
            if model["solid"] and not batched:
                assert phy.stat().st_size <= 800_000
    for name in scenery["textures"]:
        if name not in source_textures:
            _ = validate_vtf(textures / f"{name}.vtf")
    for path in scenery["materials"]:
        assert (namespace_root / path).is_file()
    for material in materials.rglob("*.vmt"):
        depth = 0
        for line in material.read_text().splitlines():
            assert line.strip()
            assert line == line.rstrip()
            if line.strip() == "}":
                depth -= 1
            assert line == "\t" * depth + line.lstrip()
            if line.strip() == "{":
                depth += 1
        assert depth == 0
    if compiled:
        for source, path in solid_batches:
            qc = (source / "model.qc").read_text()
            expected = int(qc.split("$maxconvexpieces ")[1].split()[0])
            assert expected > 0
            actual = len(compiled_hulls((namespace_root / path.with_suffix(".phy")).read_bytes()))
            assert actual == expected, (path, actual, expected)
    if region == "50_50" and not skip_collision and not terrain_only:
        assert solid_batches
        assert list(map(int, collision_models)) == sorted(map(int, collision_models))
        assert all(
            config and config.get("surfaceprop", True) for config in collision_models.values()
        )
        assert all(
            config.get("solid") in {None, False, "passableToPlayers"}
            for config in collision_models.values()
        )
        nonsolid = [placement for placement in scenery["placements"] if not placement["solid"]]
        assert nonsolid
        for placement in nonsolid:
            batch = scenery_models[placement["model"]]
            if batch.get("animation") is not None:
                continue
            assert batch["model"].startswith(f"{model_root}/nonsolid_")
            assert len(batch["materials"]) <= 64
            assert placement["position"] == [0, 0, 0]
        scale = json.loads((root / "complete.json").read_text())["scale"]
        if compiled and math.isclose(scale, 0.68):
            # Off-axis vertices from the 50_50 scenery placements catch a rotated batch.
            landmarks = [(1383.12, -1385.16, 85.34), (608.94, -1362.72, 183.94)]
            region_models = namespace_root / model_root
            batch_vertices = [
                vertex
                for path in region_models.glob("nonsolid_*.vvd")
                for vertex in compiled_positions(path)
            ]
            for point in landmarks:
                assert any(math.dist(point, vertex) < 0.05 for vertex in batch_vertices), point
        assert any(path.name.startswith("passable_") for _, path in solid_batches)
        assert {25109, 36746, 36748, 36753}.isdisjoint(scenery["modelIds"])
        for placement in scenery["placements"]:
            path = Path(placement["model"])
            if path.parent.name.isdecimal():
                assert scenery_models[placement["model"]].get("animation") is not None
        ladders = scenery["ladders"]
        hatch_ladder_positions = {
            tuple(position) for model_id, position, _ in scenery["modelLabels"] if model_id == 36677
        }
        assert len(hatch_ladder_positions) == 2
        assert len(ladders) == 12
        for ladder in ladders:
            bottom, top = ladder["heights"]
            assert len(ladder["position"]) == 3
            if tuple(ladder["position"]) in hatch_ladder_positions:
                assert math.isclose(bottom, -224 * scale * 0.5, rel_tol=1e-6)
                assert math.isclose(top, 120 * scale * 0.5, rel_tol=1e-6)
                continue
            assert math.isclose(bottom, 0)
            assert any(
                math.isclose(top, scale * 0.5 * height, rel_tol=1e-6) for height in (120, 240)
            )
        if compiled:
            hull_counts = {
                (34358, "wood"): 2,
                (3531, "solidmetal"): 2,
                (3532, "solidmetal"): 2,
                (36509, "solidmetal"): 2,
                (36464, "solidmetal"): 1,
                (36554, "concrete"): 1,
                (36660, "concrete"): 1,
                (36792, "wood"): 2,
                (36662, "concrete"): 2,
                (36595, "concrete"): 4,
                (36595, "glass"): 3,
                (36728, "concrete"): 4,
                (36728, "glass"): 1,
                (36731, "concrete"): 2,
                (25061, "wood"): 3,
                (25063, "wood"): 3,
                (36474, "wood"): 2,
                (36525, "wood"): 2,
                (36620, "concrete"): 4,
                (36620, "glass"): 2,
                (36780, "wood"): 1,
            }
            for model in scenery_models.values():
                path = Path(model["model"])
                if path.parent.name.isdecimal() and model["solid"]:
                    key = int(path.parent.name), model["surfaceProp"]
                    phy = namespace_root / path.with_suffix(".phy")
                    if key in hull_counts and phy.is_file():
                        assert len(compiled_hulls(phy.read_bytes())) == hull_counts[key], key
        native_sequences = {
            (int(path.parent.name), model.get("animation"))
            for model in scenery_models.values()
            if (path := Path(model["model"])).parent.name.isdecimal()
        }
        assert {(3453, 1017), (35878, 477), (36492, None)} <= native_sequences
        assert all(model_id != 36492 or seq is None for model_id, seq in native_sequences)
        split_surfaces = {
            "glass": (11208, 36597, 36620, 36626, 36637, 36644, 36728, 36732),
            "solidmetal": (36573,),
            "wood": (36544, 36549, 36556, 36565, 36665),
        }
        solid_materials = {
            (int(path.parent.name), model["surfaceProp"])
            for model in scenery_models.values()
            if model["surfaceProp"] != "none"
            and (path := Path(model["model"])).parent.name.isdecimal()
        }
        assert (3453, "wood") in solid_materials
        for surface, model_ids in split_surfaces.items():
            for model_id in model_ids:
                assert (model_id, surface) in solid_materials
                assert (model_id, "wood" if model_id == 11208 else "concrete") in solid_materials
    assert "atlasImages" not in manifest
    assert "groundBlending" not in manifest
    assert (root / "open_in_blender.py").is_file()
    assert not (root / "preview" / f"{region}.gltf").exists()
    assert not (root / "preview" / f"{region}.bin").exists()
    assert set(manifest["sourceTextures"]) == set(manifest["textureChecksums"])
    for name, checksum in manifest["textureChecksums"].items():
        assert zlib.crc32((textures / f"{name}.vtf").read_bytes()) == checksum
    assert render_triangles == manifest["triangles"]
    if region == "50_50":
        assert render_triangles == 11475
        assert manifest["trianglesPerFloor"] == [8847, 1100, 724, 62]
        assert manifest["underwaterTriangles"] == 742
        # The underwater bed and adjoining bank share these shoreline vertices.
        unit = json.loads((root / "complete.json").read_text())["scale"] * 64
        for x, y in [(33.5, 58), (33.5, 59), (34.5, 49), (34.5, 50), (34.5, 56.75)]:
            px, py = (x - 32) * unit, (y - 32) * unit
            heights = [
                z for vx, vy, z in terrain_vertices if abs(vx - px) < 1e-4 and abs(vy - py) < 1e-4
            ]
            assert heights, f"no shoreline vertices at {x}/{y}"
            assert all(abs(h) < 1e-5 for h in heights), f"shoreline gap at {x}/{y}: {heights}"
    print(  # ruff: ignore[print]
        f"PASS: {render_triangles} triangles, four floors, native textures,",
        "valid DMX graphs, mips, winding, and collision data",
    )


if __name__ == "__main__":
    validate(sys.argv[1])
