#!/bin/sh
# 自分のホームに入れる（管理者の権限は要らない）。`./install.sh --uninstall` で外す
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/robsidian.desktop"
icon="$data/icons/hicolor/256x256/apps/robsidian.png"

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$bin/robsidian" "$bin/rob" "$desktop" "$icon" "$data/applications/"robsidian-link-*.desktop
  echo "外しました（ノートと設定は残っています）"
  exit
fi

mkdir -p "$bin" "$(dirname "$desktop")" "$(dirname "$icon")"
# 動いている途中でも入れ替えられるように、消してから置く
rm -f "$bin/robsidian" "$bin/rob"
cp "$here/robsidian" "$here/rob" "$bin/"
cp "$here/robsidian.png" "$icon"
# メニューから起動するときは ~/.local/bin が PATH に無いことがあるので、場所を書いておく
sed "s|^Exec=.*|Exec=\"$bin/robsidian\"|" "$here/robsidian.desktop" >"$desktop"
echo "$bin に入れました。アプリの一覧に Robsidian が出ます"
case ":$PATH:" in
*":$bin:"*) ;;
*) echo "rob を使うには、$bin を PATH に足してください" ;;
esac
