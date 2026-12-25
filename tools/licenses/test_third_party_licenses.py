#!/usr/bin/env python3
"""third_party_licenses.py の自己テスト。

検査が緩んで何でも通すようになったときに気づけるよう、実際の部品と一覧を使い、
「正しいものは通り、欠けたものは落ちる」ことを確かめる。

使い方: python3 tools/licenses/test_third_party_licenses.py
"""

import copy
import re
import tomllib
import unittest

import third_party_licenses as tool


class ExpressionTest(unittest.TestCase):
    def allowed(self, expression, *names):
        return tool.expression_allowed(expression, lambda name: name in names)

    def test_or_needs_one_side(self):
        self.assertTrue(self.allowed("GPL-2.0-only OR MIT", "MIT"))
        self.assertTrue(self.allowed("MIT/Apache-2.0", "Apache-2.0"))
        self.assertFalse(self.allowed("GPL-2.0-only OR SSPL-1.0", "MIT"))

    def test_and_needs_both_sides(self):
        self.assertTrue(self.allowed("(MIT OR Apache-2.0) AND Unicode-3.0", "MIT", "Unicode-3.0"))
        self.assertFalse(self.allowed("(MIT OR Apache-2.0) AND Unicode-3.0", "MIT"))
        # AND は OR より先に結び付く。
        self.assertTrue(self.allowed("MIT OR Apache-2.0 AND Zlib", "MIT"))
        self.assertFalse(self.allowed("MIT OR Apache-2.0 AND Zlib", "Apache-2.0"))

    def test_exception_is_a_different_license(self):
        self.assertFalse(self.allowed("Apache-2.0 WITH LLVM-exception", "Apache-2.0"))
        self.assertTrue(
            self.allowed("Apache-2.0 WITH LLVM-exception", "Apache-2.0 WITH LLVM-exception")
        )

    def test_unreadable_expression_is_an_error(self):
        for expression in ("", "MIT OR", "(MIT", "MIT Apache-2.0", "MIT)"):
            with self.subTest(expression), self.assertRaises(ValueError):
                self.allowed(expression, "MIT")


class RealListTest(unittest.TestCase):
    """実際の Cargo.lock・設定・リポジトリにある一覧を使う。"""

    @classmethod
    def setUpClass(cls):
        cls.base_config = tomllib.loads(tool.CONFIG.read_text(encoding="utf-8"))
        cls.current = tool.OUTPUT.read_text(encoding="utf-8")
        cls.crates = tool.collect_crates(cls.base_config)

    def setUp(self):
        self.config = copy.deepcopy(self.base_config)

    def problems(self):
        crates = copy.deepcopy(self.crates)
        return tool.attach_texts(crates, self.config) + tool.check_licenses(crates, self.config)

    def without(self, key):
        """一覧の Part 1 から部品を1つ消した文面。"""
        name, version = key.split("@")
        entry = re.compile(rf"^{re.escape(name)} {re.escape(version)}\n(?:  .*\n)+\n", re.MULTILINE)
        text, count = entry.subn("", self.current)
        self.assertEqual(count, 1)
        return text

    def test_current_state_passes(self):
        self.assertEqual(self.problems(), [])

    def test_removing_any_allowed_license_fails(self):
        for name in self.base_config["licenses"]:
            with self.subTest(name):
                self.config = copy.deepcopy(self.base_config)
                del self.config["licenses"][name]
                self.assertTrue(any("許可の一覧に無い" in p and name in p for p in self.problems()))

    def test_unknown_license_fails(self):
        crates = copy.deepcopy(self.crates)
        tool.attach_texts(crates, self.config)
        crates["cpal@0.15.3"]["package"]["license"] = None
        self.assertEqual(
            tool.check_licenses(crates, self.config), ["cpal@0.15.3: ライセンスが書かれていません（不明）"]
        )

    def test_missing_license_text_fails(self):
        # 補いの文面を外すと、クレートの中だけでは文面が足りない部品が全部挙がる。
        self.config["supplements"] = []
        problems = "\n".join(self.problems())
        for supplement in self.base_config["supplements"]:
            for key in supplement["crates"]:
                self.assertIn(f"{key}: ", problems)

    def test_supplement_for_another_version_fails(self):
        self.config["supplements"][0]["crates"] = ["alloc-stdlib@0.2.3", "alloc-stdlib@0.3.0"]
        problems = "\n".join(self.problems())
        self.assertIn("alloc-stdlib@0.2.3 は、今の部品にありません", problems)
        self.assertIn("alloc-stdlib@0.2.4: BSD-3-Clause のライセンス文が", problems)

    def test_removed_component_fails_in_both_checks(self):
        # Mac だけ・Windows だけ・両方で使う部品を1つずつ。
        for key, labels in (("objc2@0.6.4", 1), ("webview2-com-sys@0.38.2", 1), ("cpal@0.15.3", 2)):
            with self.subTest(key):
                broken = self.without(key)
                self.assertIn(
                    f"一覧に載っていない部品があります: {key}", tool.compare(broken, self.current)
                )
                _, problems = tool.compare_with_tree(broken, self.config)
                self.assertEqual(len([p for p in problems if p.endswith(f": {key}")]), labels)

    def test_changed_text_is_outdated(self):
        broken = self.current.replace("Tauri Apps Contributors", "", 1)
        self.assertNotEqual(broken, self.current)
        self.assertEqual(len(tool.compare(broken, self.current)), 1)

    def test_every_component_is_listed_with_its_copyright(self):
        listed = tool.listed_crates(self.current)
        self.assertEqual(listed.keys(), self.crates.keys())
        crates = copy.deepcopy(self.crates)
        tool.attach_texts(crates, self.config)
        for key, crate in crates.items():
            for name, text in crate["texts"]:
                for line in text.splitlines():
                    if re.match(r"\s*copyright\b.*\d{4}", line, re.IGNORECASE):
                        self.assertIn(" ".join(line.split()), self.squashed_current(), f"{key} {name}")

    def squashed_current(self):
        if not hasattr(type(self), "_squashed"):
            type(self)._squashed = " ".join(self.current.split())
        return self._squashed

    def test_standard_mit_text_leads_to_the_authors(self):
        # 標準の MIT 文には著作権表示が無く、作者は部品の項目を見るよう案内している。
        # 案内どおり、項目に作者名か、作者名が無いことの説明（その部品の入手先つき）があること。
        crates = copy.deepcopy(self.crates)
        tool.attach_texts(crates, self.config)
        keys = [k for k, c in crates.items() if any(n.startswith("MIT.txt,") for n, _ in c["texts"])]
        self.assertTrue(keys)
        for key in keys:
            with self.subTest(key):
                name, version = key.split("@")
                entry = self.current.split(f"\n\n{name} {version}\n  License: ")[1].split("\n\n")[0]
                if crates[key]["package"]["authors"]:
                    self.assertRegex(entry, r"\n  Authors:    \S")
                else:
                    repository = re.escape(crates[key]["package"]["repository"])
                    self.assertRegex(entry, rf"\n  Note:       .*names no authors.*{repository}")

    def test_mpl_components_have_a_source_link(self):
        section = self.current.split("Part 1: ")[0]
        mpl = [k for k, c in self.crates.items() if "MPL-2.0" in c["package"]["license"]]
        self.assertEqual(len(mpl), 5)
        for key in mpl:
            name, version = key.split("@")
            self.assertIn(f"https://static.crates.io/crates/{name}/{name}-{version}.crate", section)

    def test_work_folder_path_is_found(self):
        self.assertEqual(tool.private_paths_in(self.current), [])
        self.assertTrue(tool.private_paths_in(f"see {tool.ROOT}/LICENSE"))


if __name__ == "__main__":
    unittest.main()
