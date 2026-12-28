---
name: gui-check
description: Robsidian の画面（egui）を、ディスプレイの無い Linux で実際に動かして確かめる。GUI の機能を足した・直したとき、不具合を再現するとき、画面のスクリーンショットが要るとき、描画の重さを測るときに使う。
---

# 画面での動作確認

単体テストで確かめられない所（入力・フォーカス・描画・保存まで通した動き）を、Xvfb と xdotool で確かめる。

## 準備（コンテナが新しいときだけ）

```bash
apt-get install -y xvfb xdotool imagemagick libxkbcommon-x11-0 libasound2-dev fonts-ipafont
```

`cargo build --workspace` で `target/debug/robsidian` を作る。重さを測るときだけ `--release` にして `ROB_BIN=target/release/robsidian` を渡す。

## 使い方

`scripts/gui.sh` を読み込むと、次の関数が使える。スクリプトは scratchpad に置き、リポジトリには入れない。

| 関数 | 内容 |
|---|---|
| `gui_start <画面番号> <vault> [設定のJSON]` | 新しい設定フォルダで起動し、窓が出るまで待つ。ログは `$GUI_LOG` |
| `gui_key <キー>...` | 窓にフォーカスしてからキーを送る（例: `ctrl+shift+p`） |
| `gui_type <文字列>` | 文字を打つ（英数字だけ。日本語はファイルに書いておく） |
| `gui_click <x> <y>` | その位置を左クリックする |
| `gui_shot <ファイル.png>` | スクリーンショットを撮る |
| `gui_stop` | 自分が起動したものだけを止める。パニックしていれば知らせる |

```bash
. .claude/skills/gui-check/scripts/gui.sh
gui_start 91 "$V" '{"autosave_secs":0.5}'
gui_click 55 81; sleep 1          # 左の一覧の1つ目のノート
gui_click 600 330; gui_type 'abc'; sleep 1
gui_shot "$OUT/typed.png"; cat "$V/a.md"
gui_stop
```

## 守ること

- **結果はファイルの中身でも確かめる。** 画面が正しくても、保存されていないことがある
- 撮った画像は必ず見る。クリックの位置がずれて、何も起きていないのに「変化なし」で通ることがある。
  「変わらないこと」を確かめるときは、同じ操作で変わる場合（対照）も1つ走らせる
- 独立した場面は、画面番号と vault を分けて並列に走らせる。1つのスクリプトは1分ほどで終わらせる
- 窓は 1280×800。左の一覧の最初の行は y=81、行の間は26px
- 重さは `ROBSIDIAN_PROFILE=<ms>` で、その時間を超えた描画の内訳をログに出す。並列に走らせると値が大きくなるので、測るときは単独で
- 日本語 IME・Windows・macOS はこの方法では確かめられない。報告では、画面で見たものとテストだけのものを分けて書く
