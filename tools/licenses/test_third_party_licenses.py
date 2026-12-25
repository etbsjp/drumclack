#!/usr/bin/env python3
"""third_party_licenses.py の自己テスト。

検査が緩んで何でも通すようになったときに気づけるよう、実際の部品と一覧を使い、
「正しいものは通り、欠けたものは落ちる」ことを確かめる。

使い方: python3 tools/licenses/test_third_party_licenses.py
"""

import copy
import html
import re
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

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


class RustStandardLibraryTest(unittest.TestCase):
    """標準ライブラリの表示（リポジトリにある実物）と、追加の許可の文。"""

    @classmethod
    def setUpClass(cls):
        cls.base_config = tomllib.loads(tool.CONFIG.read_text(encoding="utf-8"))
        cls.page = tool.RUST_STD_OUTPUT.read_text(encoding="utf-8")

    def setUp(self):
        self.config = copy.deepcopy(self.base_config)

    def test_current_notices_pass(self):
        self.assertEqual(tool.check_rust_std(self.page, self.config), [])

    def test_missing_notices_fail(self):
        self.assertTrue(tool.check_rust_std("", self.config))

    def test_every_exception_is_needed(self):
        # 「配布物に入らない」と書いた部品を外すと、確かめるよう求められる（MPL-2.0 の部品も含む）。
        for name in self.base_config["rust_std"]["not_in_app"]:
            with self.subTest(name):
                self.config = copy.deepcopy(self.base_config)
                self.config["rust_std"]["not_in_app"].remove(name)
                problems = tool.check_rust_std(self.page, self.config)
                self.assertEqual(len(problems), 1)
                self.assertIn(name, problems[0])

    def test_exception_for_another_version_fails(self):
        self.config["rust_std"]["not_in_app"].append("rug-0.0.1")
        self.assertEqual(len(tool.check_rust_std(self.page, self.config)), 1)

    def test_license_texts_of_the_library_itself_are_included(self):
        # 標準ライブラリ本体の項目はライセンス名だけなので、全文がファイルのどこかに入っていること。
        text = html.unescape(self.page)
        found = tool.licenses_in_texts([("", text)], self.config)
        self.assertLessEqual({"MIT", "Apache-2.0", "Unicode-3.0"}, found)
        self.assertIn("LLVM Exceptions to the Apache 2.0 License", text)

    def test_list_leads_to_the_notices_of_the_pinned_version(self):
        preface = tool.OUTPUT.read_text(encoding="utf-8").split("Part 1: ")[0]
        self.assertIn(f"Rust standard library (Rust {tool.pinned_rust_version()})", preface)
        self.assertIn(tool.RUST_STD_OUTPUT.name, preface)

    def test_additional_permission_is_in_the_list_and_both_readmes(self):
        self.assertIn(f"\n{tool.ADDITIONAL_PERMISSION}\n", tool.OUTPUT.read_text(encoding="utf-8"))
        english, japanese = (tool.ROOT / "README.md").read_text(encoding="utf-8").split("\n## ライセンス\n")
        for readme in (english, japanese):
            self.assertIn(f"\n> {tool.ADDITIONAL_PERMISSION}\n", readme)


class HostOnlyComponentTest(unittest.TestCase):
    """作業しているパソコンの OS のためだけに入る部品を、配布物の漏れと数えないこと。

    `cargo tree` は、ビルド中だけ動く部品（proc-macro）の先を、作業しているパソコンの OS で数える。
    Mac で実際に起きた誤検知（tauri-macros の先の swift-rs）と同じ形を、小さなプロジェクトで作る。
    「いま動かしている OS だけで使う部品」を置くので、どの OS で実行しても確かめられる。

        app ─┬─ linked
             └─ macros（proc-macro）─┬─ macro-helper
                                     └─ host-only（いま動かしている OS のときだけ）── host-only-child
    """

    @classmethod
    def setUpClass(cls):
        work = tempfile.TemporaryDirectory()
        cls.addClassCleanup(work.cleanup)
        cls.work = Path(work.name)
        version = subprocess.run(["rustc", "-vV"], check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout
        host = re.search(r"^host: (\S+)$", version, re.MULTILINE)[1]
        targets = tomllib.loads(tool.CONFIG.read_text(encoding="utf-8"))["targets"]
        cls.target = next(target for target in targets if target["triple"] != host)

        cls.write_crate("linked")
        cls.write_crate("macro-helper")
        cls.write_crate("host-only-child")
        cls.write_crate("host-only", '[dependencies]\nhost-only-child = { path = "../host-only-child" }')
        cls.write_crate(
            "macros",
            '[lib]\nproc-macro = true\n[dependencies]\nmacro-helper = { path = "../macro-helper" }\n'
            f'[target.{host}.dependencies]\nhost-only = {{ path = "../host-only" }}',
        )
        manifest = cls.write_crate(
            "app", '[dependencies]\nlinked = { path = "../linked" }\nmacros = { path = "../macros" }'
        )
        subprocess.run(
            ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(manifest)],
            check=True,
            stderr=subprocess.DEVNULL,
        )
        patcher = mock.patch.object(tool, "MANIFEST", manifest)
        patcher.start()
        cls.addClassCleanup(patcher.stop)

    @classmethod
    def write_crate(cls, name, extra=""):
        crate = cls.work / name
        (crate / "src").mkdir(parents=True)
        (crate / "src" / "lib.rs").touch()
        manifest = crate / "Cargo.toml"
        manifest.write_text(
            f'[package]\nname = "{name}"\nversion = "1.0.0"\nedition = "2021"\n{extra}\n', encoding="utf-8"
        )
        return manifest

    def missing_from(self, *names):
        """names だけを載せた一覧を突き合わせて、漏れと数えられた部品の名前を返す。"""
        listed = "".join(
            f"{name} 1.0.0\n  License:    MIT\n  Used for:   {self.target['label']}\n\n" for name in names
        )
        _, problems = tool.compare_with_tree(listed, {"targets": [self.target]})
        return [problem.split(": ")[-1].removesuffix("@1.0.0") for problem in problems]

    def test_cargo_tree_really_counts_the_host_only_component(self):
        # 前提の確認。cargo の数え方が変わって余分に出なくなったら、この組のテストは意味を失う。
        tree = tool.cargo("tree", "-e", "normal", "--target", self.target["triple"], "--prefix", "none")
        self.assertIn("host-only v1.0.0", tree)

    def test_host_only_component_is_not_a_leak(self):
        self.assertEqual(self.missing_from("linked", "macros", "macro-helper"), [])

    def test_real_leaks_are_still_found(self):
        # アプリに組み込む部品・ビルド中だけ動く部品・その先の部品を、1つずつ一覧から消す。
        names = ["linked", "macros", "macro-helper"]
        for name in names:
            with self.subTest(name):
                self.assertEqual(self.missing_from(*(n for n in names if n != name)), [name])


if __name__ == "__main__":
    unittest.main()
