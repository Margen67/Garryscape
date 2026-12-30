# ruff: file-ignore[implicit-namespace-package]
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Compile Revision 530 surface rules into the converter's Source overrides."""

import json
import math
import sys
from dataclasses import dataclass, field
from pathlib import Path
from urllib.request import urlopen

URL = "https://raw.githubusercontent.com/Margen67/sbox-mounts/refs/heads/rs/RuneScape/Code/Revision530/overrides.rules"
ROOT = Path(__file__).resolve().parents[1]
LOCAL = ROOT / "overrides/2009scape"
MAX_ID = 65535
ALIAS = {"ceramic": "tile", "fabric": "cloth"}


@dataclass
class Node:
    """A tab-delimited field or numeric selector."""

    value: str = ""
    children: dict[str, "Node"] = field(default_factory=dict[str, "Node"])

    def merge(self, other: "Node") -> "Node":
        """Apply field-level inheritance, retaining siblings of a nested override.

        Returns:
            Merged fields.

        """
        result = Node(other.value, self.children.copy() if not other.value else {})
        for key, child in other.children.items():
            if key != "inherit":
                result.children[key] = result.children.get(key, Node()).merge(child)
        return result


def ids(selector: str) -> list[int]:
    """Expand grouped selectors and inclusive ranges.

    Returns:
        Expanded identifiers.

    Raises:
        ValueError: For invalid rule data.

    """
    result: list[int] = []
    for token in selector.split():
        first, _, last = token.partition("-")
        low, high = int(first), int(last or first)
        if not 0 <= low <= high <= MAX_ID:
            raise ValueError(selector)
        result.extend(range(low, high + 1))
    return result


def read_tree(text: str) -> Node:
    """Parse a tab-indented rules file.

    Returns:
        Root of the field tree.

    Raises:
        ValueError: For duplicate fields or malformed indentation.

    """
    root = Node()
    path = [root]
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.partition("//")[0].rstrip()
        if not line:
            continue
        indent = len(line) - len(line.lstrip("\t"))
        body = line[indent:]
        if indent >= len(path) or body[0].isspace():
            msg = f"Invalid indentation on line {number}"
            raise ValueError(msg)
        key, _, value = body.partition(" ")
        if key[0].isdigit():
            key, value = body, ""
        path = path[: indent + 1]
        if key in path[-1].children:
            msg = f"Duplicate field on line {number}: {key}"
            raise ValueError(msg)
        child = Node(value)
        path[-1].children[key] = child
        path.append(child)
    if not root.children:
        msg = "Empty overrides file"
        raise ValueError(msg)
    return root


def index_rules(root: Node) -> dict[str, dict[int, Node]]:
    """Index grouped rules.

    Returns:
        Model and texture lookup tables.

    Raises:
        ValueError: For duplicate selectors.

    """
    pending: dict[str, dict[int, Node]] = {"model": {}, "texture": {}}
    for group, block in root.children.items():
        for kind, node in block.children.items():
            for identifier in ids(group):
                if identifier in pending[kind]:
                    msg = f"Duplicate {kind} {identifier}"
                    raise ValueError(msg)
                pending[kind][identifier] = node
    return pending


def parse(text: str) -> dict[str, dict[int, Node]]:
    """Read the published rule tree, resolving inheritance before lowering it.

    Returns:
        Resolved model and texture rules.

    """
    root = read_tree(text)
    pending = index_rules(root)
    resolved: dict[str, dict[int, Node]] = {"model": {}, "texture": {}}
    visiting: set[tuple[str, int]] = set()

    def resolve(kind: str, identifier: int) -> Node:
        if identifier in resolved[kind]:
            return resolved[kind][identifier]
        key = (kind, identifier)
        if key in visiting:
            msg = f"Inheritance cycle at {key}"
            raise ValueError(msg)
        visiting.add(key)
        node = pending[kind][identifier]
        if parent := node.children.get("inherit"):
            source, number = parent.value.split()
            node = resolve(source, int(number)).merge(node)
        visiting.remove(key)
        resolved[kind][identifier] = node
        return node

    return {kind: {key: resolve(kind, key) for key in entries} for kind, entries in pending.items()}


def numeric(node: Node) -> float:
    """Read a finite, nonnegative patch dimension or damage parameter.

    Returns:
        Validated number.

    Raises:
        ValueError: For invalid rule data.

    """
    value = float(node.value)
    if not math.isfinite(value) or value < 0:
        raise ValueError(node.value)
    return value


def patch(model: dict[str, object], node: Node) -> None:
    """Translate boundary tests and geometric seam repairs into native model units."""
    fields = node.children
    enabled = fields.get("boundaries", Node("true")).value == "true"
    limits = {key: numeric(item) for key, item in fields.items() if key.startswith(("min", "max"))}
    if enabled:
        model["visualCaps"] = "all"
    else:
        _ = model.pop("visualCaps", None)
    model["patchLimits"] = limits
    for key, output in (
        ("width", "visualSeamWidth"),
        ("baseHeight", "visualBaseSeamHeight"),
        ("undersideWidth", "visualUndersideWidth"),
        ("undersideExtension", "visualUndersideExtension"),
    ):
        if key in fields:
            model[output] = numeric(fields[key])
    if sides := fields.get("twoSided"):
        if sides.value:
            model["twoSided"] = sides.value == "true"
        else:
            model["twoSidedTextures"] = [
                i for group in sides.children["textures"].children for i in ids(group)
            ]


def texture_modes(model: dict[str, object], selectors: Node) -> None:
    """Collect per-texture collision exceptions.

    Raises:
        ValueError: For unsupported collision modes.

    """
    disabled: list[int] = []
    secondary: list[int] = []
    for group, entry in selectors.children.items():
        mode = entry.children["solid"].value
        if mode == "false":
            disabled.extend(ids(group))
        elif mode == "passableToPlayers":
            secondary.extend(ids(group))
        else:
            raise ValueError(mode)
    if disabled:
        model["disabledTextures"] = disabled
    if secondary:
        model["separateTextures"] = secondary
        model["passableSecondary"] = True


def compile_rules(text: str, output: Path) -> None:
    """Retain Source hull recipes while importing shared rendering and collision rules."""
    rules = parse(text)
    models: dict[str, dict[str, object]] = json.loads((LOCAL / "models.json").read_text())
    textures: dict[str, str] = json.loads((LOCAL / "textures.json").read_text())
    damage: dict[str, dict[str, object]] = {}
    for identifier, node in rules["texture"].items():
        if surface := node.children.get("surface"):
            textures[str(identifier)] = ALIAS.get(surface.value, surface.value)
        if hazard := node.children.get("damage"):
            damage[str(identifier)] = {
                "type": hazard.children["type"].value,
                "amount": numeric(hazard.children["amount"]),
                "interval": numeric(hazard.children.get("interval", Node(".6"))),
            }
    for identifier, node in rules["model"].items():
        model = models.setdefault(str(identifier), {})
        if surface := node.children.get("surface"):
            model["surfaceprop"] = [ALIAS.get(surface.value, surface.value)]
        if solid := node.children.get("solid"):
            model["solid"] = {
                "true": True,
                "false": False,
                "passableToPlayers": "passableToPlayers",
            }[solid.value]
        if seams := node.children.get("patchSeams"):
            patch(model, seams)
        if selectors := node.children.get("textures"):
            texture_modes(model, selectors)
    for name, data in (("models", models), ("textures", textures), ("damage", damage)):
        _ = (output / f"{name}.json").write_text(
            json.dumps(data, separators=(",", ":")), encoding="utf-8"
        )


def download() -> str:
    """Download the shared configuration as data.

    Returns:
        Published rules in UTF-8.

    """
    with urlopen(URL, timeout=30) as response:
        return response.read().decode("utf-8-sig")


if __name__ == "__main__":
    destination = Path(sys.argv[1])
    if sys.argv[2:] == ["--fetch"]:
        content = download()
        _ = parse(content)
        destination.parent.mkdir(parents=True, exist_ok=True)
        if not destination.exists() or destination.read_text(encoding="utf-8") != content:
            _ = destination.write_text(content, encoding="utf-8", newline="\n")
    else:
        compile_rules(
            Path(sys.argv[2]).read_text(encoding="utf-8") if sys.argv[2:] else download(),
            destination,
        )
