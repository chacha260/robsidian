---
name: release-pr
description: Robsidian の変更を、コミット前の確認からプルリクエスト、CI、マージ後の GitHub Releases の公開まで進める。コミットする前、PR を作るとき、CI が失敗したとき、リリースが公開されないときに使う。
---

# 確認からリリースまで

`main` にマージすると、ルートの `Cargo.toml` のバージョンで自動で公開される（`.github/workflows/release.yml`）。

## 1. コミットの前

- `git show origin/main:Cargo.toml` のバージョンを確かめ、機能追加・修正ならそれより1つ上にする（1つの PR で1回だけ）。文書だけなら上げない
- `docs/ROADMAP.md`（該当項目）と `README.md` を合わせる
- 次で、CI と同じ確認を並列に走らせる。最後の行が `すべて通りました` になるまで直す

```bash
.claude/skills/release-pr/scripts/check.sh
```

- GUI の変更は `gui-check` の skill で画面も確かめる
- 整形だけの変更は別のコミットにする

## 2. プルリクエスト

- 本文は日本語で、概要・変更・動きが変わる所・確認・残る制限。画面で確かめたものと、テストだけのもの・確かめていない OS を分けて書く
- マージは、ユーザーが頼んだときだけ。先頭のコミットの CI（lint と3つの OS）がすべて成功し、競合が無いことを確かめ、そのコミットを指定してマージする

## 3. マージの後

- Release のワークフローが終わるのを待ち、`releases/tags/v<バージョン>` に Windows・macOS・Linux の3つのファイルがあることを確かめてから「公開した」と伝える
- `The job was not acquired by Runner of type hosted` は、GitHub の macOS のマシン不足で、コードの問題ではない。失敗したジョブを1回再実行し、だめなら2時間ほど空ける（すぐ繰り返しても同じ結果になる）
- 配布の形（`packaging/`）を変えたら、`packaging/package.sh` が CI の3つの OS で通ったことも確かめる
- テストや lint の失敗は原因を直す。テストを飛ばして通さない
