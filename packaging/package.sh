#!/usr/bin/env bash
# `cargo build --release` でできた実行ファイルを、配布の形にまとめる。
#   packaging/package.sh <タグ> <OS の名前>
# できるもの: robsidian-<タグ>-<OS の名前>.zip と -setup.exe（Windows）/ .tar.gz（macOS・Linux）
set -euo pipefail

tag=$1
name=$2
cd "$(dirname "$0")/.."
bin=target/release
dir="robsidian-$tag-$name"
version=$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"(.*)".*/\1/')

rm -rf "$dir"
mkdir "$dir"
cp README.md "$dir/"

case "$(uname -s)" in
Darwin)
  app="$dir/Robsidian.app/Contents"
  mkdir -p "$app/MacOS" "$app/Resources"
  cp $bin/robsidian "$app/MacOS/"
  cp packaging/macos/robsidian.icns "$app/Resources/"
  sed "s/@VERSION@/$version/g" packaging/macos/Info.plist >"$app/Info.plist"
  plutil -lint "$app/Info.plist"
  # 開発者の署名ではない（公証もしていない）。まとめた形に合う、その場しのぎの署名を付け直す
  codesign --force --sign - "$dir/Robsidian.app"
  codesign --verify --strict "$dir/Robsidian.app"
  cp $bin/rob "$dir/"
  tar czf "$dir.tar.gz" "$dir"
  ;;
Linux)
  cp $bin/robsidian $bin/rob "$dir/"
  cp packaging/linux/robsidian.desktop packaging/linux/install.sh "$dir/"
  cp assets/icon-256.png "$dir/robsidian.png"
  tar czf "$dir.tar.gz" "$dir"
  ;;
*)
  # 入っていないパソコンのある DLL が要らないこと（.cargo/config.toml）
  if grep -qai 'vcruntime[0-9]*\.dll' $bin/robsidian.exe $bin/rob.exe; then
    echo "Visual C++ の再頒布可能パッケージが要る実行ファイルになっています" >&2
    exit 1
  fi
  cp $bin/robsidian.exe $bin/rob.exe "$dir/"
  7z a "$dir.zip" "$dir" >/dev/null
  # インストーラー（Inno Setup）
  iscc="/c/Program Files (x86)/Inno Setup 6/ISCC.exe"
  if [ ! -f "$iscc" ] && [ -n "${CI:-}" ]; then
    choco install innosetup --yes --no-progress --version 6.7.1
  fi
  # `/D…` を、Git Bash がパスとして書き換えないようにする
  MSYS_NO_PATHCONV=1 "$iscc" /Qp "/DVersion=$version" "/DOutput=$dir-setup" packaging/windows/robsidian.iss
  ;;
esac
ls -l "$dir" "$dir"[.-]*
