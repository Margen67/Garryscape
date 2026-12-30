# ruff: file-ignore[implicit-namespace-package]
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Exercise the shared rule compiler without network access."""

import json
import tempfile
import unittest
from pathlib import Path

from tools.overrides import compile_rules, parse


class Overrides(unittest.TestCase):
    """Verify rule inheritance and translation to Source."""

    def test_inheritance(self) -> None:
        """A child can override one field and add nested texture selectors."""
        source = (
            "2-3 5 // forward reference\n\tmodel\n\t\tinherit model 1\n"
            "\t\tpatchSeams\n\t\t\twidth 3\n\t\t\ttwoSided\n\t\t\t\ttextures\n\t\t\t\t\t7\n"
            "1\n\tmodel\n\t\tsolid true\n\t\tpatchSeams\n\t\t\twidth 1\n"
            "\t\t\ttwoSided\n\t\t\t\ttextures\n\t\t\t\t\t8-9\n"
        )
        with tempfile.TemporaryDirectory() as folder:
            compile_rules(source, Path(folder))
            models = json.loads((Path(folder) / "models.json").read_text(encoding="utf-8"))
        self.assertEqual(models["1"]["visualSeamWidth"], 1)
        for key in ("2", "3", "5"):
            self.assertTrue(models[key]["solid"])
            self.assertEqual(models[key]["visualSeamWidth"], 3)
            self.assertCountEqual(models[key]["twoSidedTextures"], [7, 8, 9])

    def test_invalid_rules(self) -> None:
        """Reject bad indentation, duplicates, cycles, empty downloads and inverted ranges."""
        for source in (
            "1\n\t\tmodel",
            "1-2\n\tmodel\n2\n\tmodel",
            "1\n\tmodel\n\t\tinherit model 1",
            "",
            "2-1\n\tmodel",
        ):
            with self.assertRaises(ValueError):
                _ = parse(source)
