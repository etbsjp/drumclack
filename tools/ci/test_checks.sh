#!/usr/bin/env bash
# 検査スクリプト（check_csp.sh / check_no_network_crates.sh / check_signature_identifier.sh /
# check_bundled_licenses.sh / check_rust_std_licenses.sh）の自己テスト。
# 「正しいものは通り、悪いものは exit 1 で落ちる」ことを確かめる。
# 検査が緩んで何でも通すようになっても、CI が気づけるようにするためのもの。

set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

failed=0

# 引数のコマンドが失敗（exit 1）することを期待する。
expect_fail() {
  local label="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    echo "NG: 落ちるはずの入力が通りました: $label" >&2
    failed=1
  else
    echo "OK: 期待どおり落ちました: $label"
  fi
}

# 引数のコマンドが成功することを期待する。
expect_pass() {
  local label="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    echo "OK: 期待どおり通りました: $label"
  else
    echo "NG: 通るはずの入力が落ちました: $label" >&2
    failed=1
  fi
}

# --- CSP ---
CONF="$ROOT/src-tauri/tauri.conf.json"
jq '.app.security.csp = "default-src *; connect-src *"' "$CONF" >"$WORK/csp_wide.json"
jq 'del(.app.security.csp)' "$CONF" >"$WORK/csp_missing.json"
jq '.app.security.dangerousDisableAssetCspModification = true' "$CONF" >"$WORK/csp_extra_key.json"

expect_pass "CSP: 現在の設定" bash "$HERE/check_csp.sh" "$CONF"
expect_fail "CSP: 緩めた値" bash "$HERE/check_csp.sh" "$WORK/csp_wide.json"
expect_fail "CSP: csp が無い" bash "$HERE/check_csp.sh" "$WORK/csp_missing.json"
expect_fail "CSP: 項目が足された" bash "$HERE/check_csp.sh" "$WORK/csp_extra_key.json"

# --- 通信系クレート ---
mkdir -p "$WORK/dummy/src"
touch "$WORK/dummy/src/lib.rs"
cat >"$WORK/dummy/Cargo.toml" <<'EOF'
[package]
name = "dummy"
version = "0.0.0"
edition = "2021"

[dependencies]
reqwest = "0.12"
EOF
mkdir -p "$WORK/clean/src"
touch "$WORK/clean/src/lib.rs"
cat >"$WORK/clean/Cargo.toml" <<'EOF'
[package]
name = "clean"
version = "0.0.0"
edition = "2021"
EOF
printf '[[package]]\nname = "clean"\nversion = "0.0.0"\n' >"$WORK/clean.lock"
printf '[[package]]\nname = "tauri-plugin-updater"\nversion = "2.0.0"\n' >"$WORK/updater.lock"

expect_pass "依存: 通信系なし" bash "$HERE/check_no_network_crates.sh" "$WORK/clean/Cargo.toml" "$WORK/clean.lock"
expect_fail "依存: reqwest を直接依存に持つ" bash "$HERE/check_no_network_crates.sh" "$WORK/dummy/Cargo.toml" "$WORK/clean.lock"
expect_fail "依存: lock に自動更新プラグイン" bash "$HERE/check_no_network_crates.sh" "$WORK/clean/Cargo.toml" "$WORK/updater.lock"

# --- 署名の識別子 ---
printf 'Executable=/x/Drumclack.app/Contents/MacOS/drumclack\nIdentifier=jp.etbs.drumclack\nFormat=app bundle\n' >"$WORK/sig_ok.txt"
printf 'Executable=/x/Drumclack.app/Contents/MacOS/drumclack\nIdentifier=drumclack-c7806a7add688b62\nFormat=app bundle\n' >"$WORK/sig_linker.txt"
printf 'Executable=/x/Drumclack.app/Contents/MacOS/drumclack\nFormat=app bundle\n' >"$WORK/sig_none.txt"
printf 'Executable=/x/Drumclack.app/Contents/MacOS/drumclack\nIdentifier=jp.etbs.drumclack.helper\nFormat=app bundle\n' >"$WORK/sig_longer.txt"
printf 'Executable=/x/Drumclack.app/Contents/MacOS/drumclack\nIdentifier=jp.evil.drumclack\nFormat=app bundle\n' >"$WORK/sig_other.txt"

expect_pass "署名の識別子: バンドルの識別子と一致" bash "$HERE/check_signature_identifier.sh" "$WORK/sig_ok.txt" jp.etbs.drumclack
expect_fail "署名の識別子: リンカーが付けた別の値" bash "$HERE/check_signature_identifier.sh" "$WORK/sig_linker.txt" jp.etbs.drumclack
expect_fail "署名の識別子: Identifier= が無い" bash "$HERE/check_signature_identifier.sh" "$WORK/sig_none.txt" jp.etbs.drumclack
# 完全一致で比べていること（前方一致・部分一致に緩めると、次の2件が通ってしまう）。
expect_fail "署名の識別子: 期待の後ろに続きがある" bash "$HERE/check_signature_identifier.sh" "$WORK/sig_longer.txt" jp.etbs.drumclack
expect_fail "署名の識別子: 末尾だけが同じ別の値" bash "$HERE/check_signature_identifier.sh" "$WORK/sig_other.txt" jp.etbs.drumclack

# --- 配布物の中のライセンス ---
for case_name in ok missing no_rust_std empty changed; do
  mkdir -p "$WORK/bundle_$case_name"
  cp "$ROOT/LICENSE" "$ROOT/THIRD-PARTY-LICENSES.txt" "$ROOT/RUST-STANDARD-LIBRARY-LICENSES.html" \
    "$WORK/bundle_$case_name/"
done
rm "$WORK/bundle_missing/THIRD-PARTY-LICENSES.txt"
rm "$WORK/bundle_no_rust_std/RUST-STANDARD-LIBRARY-LICENSES.html"
: >"$WORK/bundle_empty/LICENSE"
echo "x" >>"$WORK/bundle_changed/THIRD-PARTY-LICENSES.txt"

expect_pass "配布物のライセンス: 3つとも入っている" bash "$HERE/check_bundled_licenses.sh" "$WORK/bundle_ok" "$ROOT"
expect_fail "配布物のライセンス: 一覧が無い" bash "$HERE/check_bundled_licenses.sh" "$WORK/bundle_missing" "$ROOT"
expect_fail "配布物のライセンス: 標準ライブラリの表示が無い" bash "$HERE/check_bundled_licenses.sh" "$WORK/bundle_no_rust_std" "$ROOT"
expect_fail "配布物のライセンス: LICENSE が空" bash "$HERE/check_bundled_licenses.sh" "$WORK/bundle_empty" "$ROOT"
expect_fail "配布物のライセンス: リポジトリの LICENSE も空" bash "$HERE/check_bundled_licenses.sh" "$WORK/bundle_empty" "$WORK/bundle_empty"
expect_fail "配布物のライセンス: 中身がリポジトリと違う" bash "$HERE/check_bundled_licenses.sh" "$WORK/bundle_changed" "$ROOT"

# --- Rust の標準ライブラリの表示 ---
# 偽の rustc（1.2.3）と、その Rust に付属する表示を置いて、リポジトリ側だけを変える。
RUST_DOC="$WORK/sysroot/share/doc/rust"
mkdir -p "$WORK/bin" "$RUST_DOC"
echo "notice of 1.2.3" >"$RUST_DOC/COPYRIGHT-library.html"
cat >"$WORK/bin/rustc" <<EOF
#!/usr/bin/env bash
case "\$1" in
  --version) echo "rustc 1.2.3 (0000000 2000-01-01)" ;;
  --print) echo "$WORK/sysroot" ;;
esac
EOF
chmod +x "$WORK/bin/rustc"

# 引数: 場合の名前、rust-toolchain.toml の版、表示の中身
make_rust_repo() {
  mkdir -p "$WORK/rust_$1"
  printf '[toolchain]\nchannel = "%s"\n' "$2" >"$WORK/rust_$1/rust-toolchain.toml"
  printf '%s' "$3" >"$WORK/rust_$1/RUST-STANDARD-LIBRARY-LICENSES.html"
}
make_rust_repo ok 1.2.3 $'notice of 1.2.3\n'
make_rust_repo version 1.2.4 $'notice of 1.2.3\n'
make_rust_repo floating stable $'notice of 1.2.3\n'
make_rust_repo notice 1.2.3 $'notice of 1.2.2\n'
make_rust_repo missing 1.2.3 ""
rm "$WORK/rust_missing/RUST-STANDARD-LIBRARY-LICENSES.html"

check_rust_std=(env "PATH=$WORK/bin:$PATH" bash "$HERE/check_rust_std_licenses.sh")
expect_pass "標準ライブラリの表示: ビルドに使う Rust と同じ" "${check_rust_std[@]}" "$WORK/rust_ok"
expect_fail "標準ライブラリの表示: Rust の版が違う" "${check_rust_std[@]}" "$WORK/rust_version"
expect_fail "標準ライブラリの表示: 版を固定していない" "${check_rust_std[@]}" "$WORK/rust_floating"
expect_fail "標準ライブラリの表示: 中身が別の版" "${check_rust_std[@]}" "$WORK/rust_notice"
expect_fail "標準ライブラリの表示: 表示が無い" "${check_rust_std[@]}" "$WORK/rust_missing"

exit "$failed"
