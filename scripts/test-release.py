#!/usr/bin/env python3
"""Offline release checks. No Docker, network, git credentials or real builds."""

import hashlib
import tempfile
import unittest
from pathlib import Path

from release import ROOT, arch_recipe, release_version


class PackagingTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.recipe = self.root / "packaging/arch/PKGBUILD"
        self.recipe.parent.mkdir(parents=True)
        self.recipe.write_bytes((ROOT / "packaging/arch/PKGBUILD").read_bytes())
        self.out = self.root / "artifacts"
        self.out.mkdir()
        self.deb = self.out / "vsrustium_0.1.10_amd64.deb"
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.10"\n')
        (self.root / "Cargo.lock").write_text('[[package]]\nname="vsr-app"\nversion="0.1.10"\n')

    def test_build_uses_checked_in_version_without_mutations(self):
        self.assertEqual(release_version(self.root), "0.1.10")
        self.assertEqual(release_version(self.root, "v0.1.10"), "0.1.10")
        for tag in ("v0.1.9", "0.1.10", "v0.1.10-rc.1", "v0.1.10\ninjected=value"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                release_version(self.root, tag)

    def test_inconsistent_or_invalid_metadata_stops_packaging(self):
        (self.root / "Cargo.lock").write_text('[[package]]\nname="vsr-app"\nversion="0.1.9"\n')
        with self.assertRaisesRegex(ValueError, "Cargo.lock"):
            release_version(self.root)
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion="0.1.10+dirty"\n')
        with self.assertRaisesRegex(ValueError, "stable"):
            release_version(self.root)

    def test_recipe_matches_actual_debian_bytes_and_preserves_source(self):
        original = self.recipe.read_bytes()
        for data in (b"first build", b"rebuilt bytes"):
            self.deb.write_bytes(data)
            arch_recipe(self.root, self.out, "0.1.10")
            result = (self.out / "PKGBUILD").read_bytes()
            self.assertNotIn(b"\r", result)
            self.assertIn(b"pkgver=0.1.10\npkgrel=1\n", result)
            digest = hashlib.sha256(data).hexdigest()
            self.assertIn(f"sha256sums=('{digest}')".encode(), result)
            self.assertEqual(self.recipe.read_bytes(), original)

    def test_missing_empty_or_ambiguous_inputs_do_not_produce_a_recipe(self):
        with self.assertRaisesRegex(ValueError, "Missing"):
            arch_recipe(self.root, self.out, "0.1.10")
        self.deb.touch()
        with self.assertRaisesRegex(ValueError, "empty"):
            arch_recipe(self.root, self.out, "0.1.10")
        self.deb.write_bytes(b"fixture")
        self.recipe.write_bytes(self.recipe.read_bytes() + b"\nsha256sums=('unexpected')\n")
        with self.assertRaisesRegex(ValueError, "exactly one"):
            arch_recipe(self.root, self.out, "0.1.10")
        self.assertFalse((self.out / "PKGBUILD").exists())


if __name__ == "__main__":
    unittest.main()
