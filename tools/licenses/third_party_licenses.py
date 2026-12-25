#!/usr/bin/env python3
"""外部の部品（クレート）のライセンス一覧 THIRD-PARTY-LICENSES.txt を作る・検査する。

使い方（リポジトリのどこから実行してもよい。Python 3.11 以降と cargo が必要）:
    python3 tools/licenses/third_party_licenses.py           # 一覧を作り直す
    python3 tools/licenses/third_party_licenses.py --check   # 一覧が最新で、許可したライセンスだけかを調べる

部品は src-tauri/Cargo.lock の版どおりに `cargo metadata` で集め、ライセンス文は各クレートに
入っているファイルをそのまま写す。設定（許可するライセンス・対象の OS・足りない文面の補い）は licenses.toml。
"""

import argparse
import difflib
import json
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
MANIFEST = ROOT / "src-tauri" / "Cargo.toml"
CONFIG = HERE / "licenses.toml"
SUPPLEMENT_DIR = HERE / "supplement"
OUTPUT = ROOT / "THIRD-PARTY-LICENSES.txt"

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
LICENSE_FILE = re.compile(r"^(un)?licen[sc]e|^copying|^copyright|^notice|^authors|^third.?party", re.IGNORECASE)
# 名前が似ているだけのソースコード（copying.rs など）は除く。
SOURCE_SUFFIXES = {".rs", ".json", ".toml"}
RULE = "=" * 80


# --- 部品を集める ---------------------------------------------------------------


def cargo(*args):
    return subprocess.run(
        ["cargo", *args, "--locked", "--manifest-path", str(MANIFEST)],
        check=True,
        stdout=subprocess.PIPE,
        encoding="utf-8",
    ).stdout


def collect_crates(config):
    """配布物の対象ごとに、アプリから通常の依存（ビルド用・テスト用を除く）でたどれる部品を集める。

    `cargo metadata` は作業しているパソコンの OS に左右されないので、どこで作っても同じ一覧になる。
    有効にしていない任意の依存も少し含むが、漏れるよりよいので落とさない。
    """
    crates = {}
    for target in config["targets"]:
        data = json.loads(
            cargo("metadata", "--format-version", "1", "--filter-platform", target["triple"])
        )
        packages = {p["id"]: p for p in data["packages"]}
        nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
        root = data["resolve"]["root"]
        seen, stack = {root}, [root]
        while stack:
            for dep in nodes[stack.pop()]["deps"]:
                is_normal = any(kind["kind"] is None for kind in dep["dep_kinds"])
                if is_normal and dep["pkg"] not in seen:
                    seen.add(dep["pkg"])
                    stack.append(dep["pkg"])
        for package_id in seen - {root}:
            package = packages[package_id]
            key = f"{package['name']}@{package['version']}"
            crates.setdefault(key, {"package": package, "labels": []})["labels"].append(target["label"])
    return dict(sorted(crates.items(), key=lambda item: item[0].split("@")))


def cargo_tree_crates(target):
    """`cargo tree` が数える部品（アプリ自身を除く）。一覧の漏れを別の経路で確かめるために使う。"""
    out = cargo("tree", "-e", "normal", "--target", target["triple"], "--prefix", "none", "-f", "{p}")
    lines = [line.split() for line in out.splitlines() if line.strip()]
    root = (lines[0][0], lines[0][1])
    return {f"{l[0]}@{l[1].removeprefix('v')}" for l in lines if (l[0], l[1]) != root}


# --- ライセンスの判定 -----------------------------------------------------------


def expression_allowed(expression, accepts):
    """SPDX のライセンス式（MIT OR Apache-2.0 など）を満たせるか。accepts は識別子を受け取り真偽を返す。"""
    # 古い書き方の「MIT/Apache-2.0」は OR と同じ意味。
    tokens = re.findall(r"[()]|[^\s()]+", expression.replace("/", " OR "))
    position = 0

    def peek():
        return tokens[position] if position < len(tokens) else None

    def take():
        nonlocal position
        token = peek()
        if token is None:
            raise ValueError(f"ライセンス式を読めません: {expression}")
        position += 1
        return token

    def parse_or():
        result = parse_and()
        while peek() == "OR":
            take()
            right = parse_and()
            result = result or right
        return result

    def parse_and():
        result = parse_term()
        while peek() == "AND":
            take()
            right = parse_term()
            result = result and right
        return result

    def parse_term():
        token = take()
        if token == "(":
            result = parse_or()
            if take() != ")":
                raise ValueError(f"ライセンス式を読めません: {expression}")
            return result
        if token in {")", "AND", "OR", "WITH"}:
            raise ValueError(f"ライセンス式を読めません: {expression}")
        if peek() == "WITH":
            take()
            token = f"{token} WITH {take()}"
        return accepts(token)

    result = parse_or()
    if peek() is not None:
        raise ValueError(f"ライセンス式を読めません: {expression}")
    return result


def squash(text):
    """空白・改行・大文字小文字・引用符の形の違いをならす。"""
    text = text.translate(str.maketrans({"“": '"', "”": '"', "‘": "'", "’": "'"}))
    return " ".join(text.split()).casefold()


def licenses_in_texts(texts, config):
    """添えた文面の中に、全文が入っているライセンスの識別子。"""
    squashed = [squash(text) for _, text in texts]
    return {
        name
        for name, rule in config["licenses"].items()
        if any(all(squash(phrase) in text for phrase in rule["text_contains"]) for text in squashed)
    }


# --- ライセンス文を集める -------------------------------------------------------


def read_text(path):
    text = path.read_text(encoding="utf-8-sig")  # 改行は LF に揃う
    return "\n".join(line.rstrip() for line in text.splitlines()).strip("\n") + "\n"


def shipped_texts(package):
    """クレートに入っているライセンス・著作権表示のファイルを全部（名前, 文面）で返す。"""
    crate_dir = Path(package["manifest_path"]).parent
    found = {
        path
        for path in crate_dir.rglob("*")
        if path.is_file() and LICENSE_FILE.match(path.name) and path.suffix not in SOURCE_SUFFIXES
    }
    if package.get("license_file"):
        found.add(crate_dir / package["license_file"])
    return [(p.relative_to(crate_dir).as_posix(), read_text(p)) for p in sorted(found)]


def attach_texts(crates, config):
    """各部品に文面を付け、見つかった問題を返す。"""
    problems = []
    for crate in crates.values():
        crate["texts"] = shipped_texts(crate["package"])
    for supplement in config["supplements"]:
        for key in supplement["crates"]:
            if key not in crates:
                problems.append(
                    f"licenses.toml の supplements にある {key} は、今の部品にありません。"
                    f"版が変わったなら {supplement['source']} で新しい版の文面を確かめて直してください"
                )
                continue
            for name in supplement["files"]:
                text = read_text(SUPPLEMENT_DIR / name)
                crates[key]["texts"].append((f"{name}, from {supplement['source']}", text))
            if "note" in supplement:
                crates[key]["note"] = supplement["note"]
    return problems


def check_licenses(crates, config):
    """許可していないライセンス・ライセンス不明・文面の不足を探す。"""
    problems = []
    for key, crate in crates.items():
        expression = crate["package"]["license"]
        if not expression:
            problems.append(f"{key}: ライセンスが書かれていません（不明）")
            continue
        in_texts = licenses_in_texts(crate["texts"], config)
        try:
            if not expression_allowed(expression, lambda name: name in config["licenses"]):
                problems.append(f"{key}: 許可の一覧に無いライセンスです: {expression}")
            elif not expression_allowed(expression, lambda name: name in in_texts):
                problems.append(
                    f"{key}: {expression} のライセンス文がクレートの中に見つかりません。"
                    "元のリポジトリの文面を licenses.toml の supplements で補ってください"
                )
        except ValueError as error:
            problems.append(f"{key}: {error}")
        if crate["package"]["source"] != CRATES_IO:
            problems.append(f"{key}: crates.io 以外から取っている部品で、入手先の URL を書けません")
    return problems


# --- 一覧を書く -----------------------------------------------------------------


def needs_source_notice(crate, config):
    expression = crate["package"]["license"] or ""
    return any(
        rule.get("source_notice") and name in re.split(r"[\s()/]+", expression)
        for name, rule in config["licenses"].items()
    )


def render(crates, config):
    # 空白の違いしかない文面は1つにまとめ、番号で参照する。
    groups = {}
    for key, crate in crates.items():
        for name, text in crate["texts"]:
            group = groups.setdefault(" ".join(text.split()), {"text": text, "users": []})
            group.setdefault("number", len(groups))
            group["users"].append(f"{key.replace('@', ' ')} ({name})")
            crate.setdefault("numbers", []).append(group["number"])

    labels = " and ".join(target["label"] for target in config["targets"])
    out = [
        "Third-party components in Drumclack",
        RULE,
        "",
        "Drumclack itself is licensed under GPL-3.0-or-later (see the LICENSE file next to this one).",
        f"The distributed app for {labels} is built with the {len(crates)} third-party components (Rust crates)",
        "listed below. Each keeps its own license. The list also covers components used only while compiling",
        "(procedural macros) and optional ones that may not end up in the app.",
        "",
        "Part 1 lists the components. Part 2 has the copyright notices and license texts, copied as they are;",
        "the numbers in brackets in Part 1 point to them. Where a component offers a choice of licenses",
        '("OR"), all texts that come with it are included.',
        "",
        "This file is generated from src-tauri/Cargo.lock by tools/licenses/third_party_licenses.py.",
        "Do not edit it by hand.",
        "",
        "",
        "Source code of the MPL-2.0 components",
        RULE,
        "",
        "These components are under the Mozilla Public License 2.0 and are used without changes.",
        "Their source code is available, at no charge, from:",
        "",
    ]
    for crate in crates.values():
        if needs_source_notice(crate, config):
            name, version = crate["package"]["name"], crate["package"]["version"]
            out.append(f"- {name} {version}")
            out.append(f"  https://static.crates.io/crates/{name}/{name}-{version}.crate")
            if crate["package"]["repository"]:
                out.append(f"  {crate['package']['repository']}")

    out += ["", "", f"Part 1: Components ({len(crates)})", RULE, ""]
    for crate in crates.values():
        package = crate["package"]
        name, version = package["name"], package["version"]
        # 連絡先（メールアドレス）は一覧に要らないので、名前だけを写す。
        authors = [re.sub(r"\s*<[^>]*>", "", author).strip() for author in package["authors"]]
        out.append(f"{name} {version}")
        out.append(f"  License:    {package['license']}")
        out.append(f"  Source:     https://crates.io/crates/{name}/{version}")
        if package["repository"]:
            out.append(f"  Repository: {package['repository']}")
        if any(authors):
            out.append(f"  Authors:    {', '.join(filter(None, authors))}")
        if "note" in crate:
            out.append(f"  Note:       {crate['note']}")
        out.append(f"  Used for:   {', '.join(crate['labels'])}")
        numbers = sorted(set(crate.get("numbers", [])))
        out.append(f"  Texts:      {' '.join(f'[{number}]' for number in numbers)}")
        out.append("")

    out += ["", f"Part 2: Copyright notices and license texts ({len(groups)})", RULE]
    for group in groups.values():
        out += ["", RULE, f"[{group['number']}] applies to:"]
        out += [f"  - {user}" for user in group["users"]]
        out += ["-" * 80, "", group["text"].rstrip("\n"), ""]
    return "\n".join(out)


def private_paths_in(text):
    """作業したパソコンのフォルダの場所が混ざっていないか。"""
    cargo_home = os.environ.get("CARGO_HOME")
    paths = {str(ROOT), str(Path.home()), *([cargo_home] if cargo_home else [])}
    return [f"一覧に作業フォルダの場所が混ざっています: {p}" for p in sorted(paths) if len(p) > 1 and p in text]


# --- 検査 -----------------------------------------------------------------------


def listed_crates(text):
    """一覧の Part 1 に載っている部品を {名前@版: 使う OS} で読む。"""
    pattern = r"^(\S+) (\S+)\n  License: .*\n(?:  .*\n)*?  Used for:   (.*)$"
    return {
        f"{m[1]}@{m[2]}": m[3].split(", ") for m in re.finditer(pattern, text, re.MULTILINE)
    }


def build(config):
    """部品を集めて一覧を作る。（一覧の文面, 見つかった問題）を返す。"""
    crates = collect_crates(config)
    problems = attach_texts(crates, config) + check_licenses(crates, config)
    text = render(crates, config)
    return text, problems + private_paths_in(text)


def compare(current, expected):
    """リポジトリにある一覧と、いま作り直した一覧の違い。"""
    if current == expected:
        return []
    remake = "作り直すには: python3 tools/licenses/third_party_licenses.py"
    have, want = listed_crates(current), listed_crates(expected)
    problems = [f"一覧に載っていない部品があります: {key}" for key in sorted(want.keys() - have.keys())]
    problems += [f"今は使っていない部品が一覧に残っています: {key}" for key in sorted(have.keys() - want.keys())]
    diff = difflib.unified_diff(
        current.splitlines(), expected.splitlines(), "リポジトリの一覧", "作り直した一覧", lineterm="", n=0
    )
    excerpt = "\n".join(list(diff)[:20])
    return problems + [f"THIRD-PARTY-LICENSES.txt が古くなっています。{remake}\n{excerpt}"]


def compare_with_tree(current, config):
    """リポジトリにある一覧を、OS ごとの `cargo tree` と突き合わせる。（数の報告, 問題）を返す。"""
    have = listed_crates(current)
    report, problems = [], []
    for target in config["targets"]:
        tree = cargo_tree_crates(target)
        listed = {key for key, labels in have.items() if target["label"] in labels}
        missing = sorted(tree - listed)
        report.append(
            f"{target['label']}（{target['triple']}）: cargo tree {len(tree)} / 一覧 {len(listed)} / 漏れ {len(missing)}"
        )
        problems += [f"cargo tree にある部品が一覧にありません（{target['label']}）: {key}" for key in missing]
    return report, problems


def main():
    parser = argparse.ArgumentParser(description="外部の部品のライセンス一覧を作る・検査する")
    parser.add_argument("--check", action="store_true", help="一覧を書き換えずに検査だけする")
    args = parser.parse_args()

    config = tomllib.loads(CONFIG.read_text(encoding="utf-8"))
    text, problems = build(config)
    if args.check:
        current = OUTPUT.read_text(encoding="utf-8") if OUTPUT.exists() else ""
        problems += compare(current, text)
    elif not problems:
        OUTPUT.write_text(text, encoding="utf-8", newline="\n")
        current = text
    else:
        current = None

    if current is not None:
        report, missing = compare_with_tree(current, config)
        problems += missing
        print(f"一覧の部品: {len(listed_crates(current))}")
        print("\n".join(report))

    for problem in problems:
        print(f"NG: {problem}", file=sys.stderr)
    if problems:
        return 1
    print("OK: 外部の部品のライセンス一覧は最新で、許可したライセンスだけです")
    return 0


if __name__ == "__main__":
    sys.exit(main())
