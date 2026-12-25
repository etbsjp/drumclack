#!/usr/bin/env bash
# 配布物の中のフォルダに、LICENSE・外部の部品の一覧・Rust の標準ライブラリの表示が入っていて、空でなく、
# リポジトリにあるものと中身が同じであることを確かめる。
#
# 使い方: check_bundled_licenses.sh <配布物の中のフォルダ> [リポジトリのフォルダ]
#   Mac:     Drumclack.app/Contents/Resources
#   Windows: インストール先（drumclack.exe と同じフォルダ）

set -euo pipefail

BUNDLED_DIR="${1:?配布物の中のフォルダを渡してください}"
REPO_DIR="${2:-.}"

failed=0
for name in LICENSE THIRD-PARTY-LICENSES.txt RUST-STANDARD-LIBRARY-LICENSES.html; do
  bundled="$BUNDLED_DIR/$name"
  if [ ! -f "$bundled" ]; then
    echo "NG: 配布物に $name が入っていません（${BUNDLED_DIR}）" >&2
    failed=1
  elif [ ! -s "$bundled" ]; then
    echo "NG: 配布物の $name が空です（${bundled}）" >&2
    failed=1
  elif ! cmp "$REPO_DIR/$name" "$bundled" >&2; then
    echo "NG: 配布物の $name がリポジトリのものと違います（${bundled}）" >&2
    failed=1
  else
    echo "OK: $name が入っています（$(wc -c <"$bundled" | tr -d ' ') バイト）"
  fi
done
exit "$failed"
