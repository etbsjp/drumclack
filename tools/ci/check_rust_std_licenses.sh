#!/usr/bin/env bash
# 配布物に入れる Rust の標準ライブラリの表示が、ビルドに使う Rust のものであることを確かめる。
# - いま動く Rust の版が rust-toolchain.toml と同じ
# - RUST-STANDARD-LIBRARY-LICENSES.html が、その Rust に付属する COPYRIGHT-library.html と同じ
#
# 使い方: check_rust_std_licenses.sh [リポジトリのフォルダ]

set -euo pipefail

cd "${1:-.}"
NOTICE=RUST-STANDARD-LIBRARY-LICENSES.html
REMAKE="作り直すには: python3 tools/licenses/third_party_licenses.py"

expected="$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)"
if [[ ! "$expected" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "NG: rust-toolchain.toml の channel が、固定した版（1.2.3 の形）ではありません: ${expected}" >&2
  exit 1
fi

actual="$(rustc --version | cut -d ' ' -f 2)"
if [ "$actual" != "$expected" ]; then
  echo "NG: ビルドに使う Rust は ${actual} ですが、rust-toolchain.toml は ${expected} です" >&2
  exit 1
fi

sysroot="$(rustc --print sysroot)"
# Windows の rustc は区切りが \ のパスを返す。
bundled_with_rust="${sysroot//\\//}/share/doc/rust/COPYRIGHT-library.html"
if [ ! -s "$NOTICE" ] || ! cmp "$bundled_with_rust" "$NOTICE" >&2; then
  echo "NG: ${NOTICE} が Rust ${actual} に付属する表示と違います。${REMAKE}" >&2
  exit 1
fi
echo "OK: 標準ライブラリの表示は、ビルドに使う Rust ${actual} のものです"
