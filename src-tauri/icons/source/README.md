# アプリのアイコンの原稿と作り直し方

| 原稿 | 使う大きさ |
|---|---|
| `app-icon.svg` | 33px 以上 |
| `app-icon-small.svg` | 32px 以下（Mac の Retina 用の2倍の絵は、実際の画素数で判断する） |

`src-tauri/icons/` の6ファイル（`32x32.png`・`128x128.png`・`128x128@2x.png`・`icon.png`・`icon.ico`・`icon.icns`）は、
この2つから `build_icons.py` で作ります。手で直さず、原稿を直して作り直してください。

## 必要なもの

アプリ本体の依存ライブラリには含めません。

- Google Chrome（SVG を、背景を透明にして各大きさで描く。作成時は 159）
- Python 3 と Pillow（作成時は 10.2。無ければ `python3 -m pip install Pillow`）

## 手順

リポジトリの一番上で実行します。

```sh
python3 src-tauri/icons/source/build_icons.py          # 6ファイルを作り直す
python3 src-tauri/icons/source/build_icons.py --check  # 作ったファイルから絵を取り出して確かめる
```

`--check` は、入っている大きさ・どちらの原稿から作られたか・四隅が透明かを1枚ずつ表示し、違いがあれば終了コード 1 で終わります。

Chrome のコマンド名が `google-chrome` でないときは、環境変数 `CHROME` で場所を渡します。

```sh
CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" python3 src-tauri/icons/source/build_icons.py
```

## 中に入れる大きさ

- `icon.ico`: 32・16・24・48・256px。先頭の絵は、Tauri が Windows の窓とタスクバーのアイコンに使います。
- `icon.icns`: 16・32・128・256・512px と、それぞれの2倍（Retina 用。最大 1024px）。

常駐のアイコン（メニューバー／トレイ）は画像ファイルではなく、`src-tauri/src/resident.rs` の `icon_rgba` が描きます。
