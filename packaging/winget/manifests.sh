#!/usr/bin/env bash
# winget に登録するためのファイル（マニフェスト）を作る。申請はしない。
#   packaging/winget/manifests.sh <版（例: 0.2.26）> <書き出すフォルダ> [インストーラー] [その URL]
# インストーラーを省くと、GitHub Releases から取ってくる
set -euo pipefail

version=${1#v}
out=$2
url=${4:-https://github.com/chacha260/robsidian/releases/download/v$version/robsidian-v$version-windows-x86_64-setup.exe}
root=$(cd "$(dirname "$0")/../.." && pwd)

setup=${3:-}
if [ -z "$setup" ]; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  setup=$tmp/setup.exe
  curl -fsSL -o "$setup" "$url"
fi
sha=$(sha256sum <"$setup" | cut -c1-64 | tr a-f A-F)
# インストーラーと同じ番号。winget が、入っている Robsidian を見分けるのに使う
app=$(sed -n 's/^AppId={\({.*}\)\r\{0,1\}$/\1/p' "$root/packaging/windows/robsidian.iss")
[ -n "$app" ] || { echo "AppId が読めません" >&2; exit 1; }

id=chacha260.Robsidian
schema=1.10.0
head() { # <種類>
  echo "# yaml-language-server: \$schema=https://aka.ms/winget-manifest.$1.$schema.schema.json"
  echo
  echo "PackageIdentifier: $id"
  echo "PackageVersion: $version"
}
tail() { # <種類>
  echo "ManifestType: $1"
  echo "ManifestVersion: $schema"
}

mkdir -p "$out"
{
  head version
  echo "DefaultLocale: ja-JP"
  tail version
} >"$out/$id.yaml"
{
  head installer
  cat <<Y
InstallerType: inno
Scope: user
InstallModes:
- interactive
- silent
- silentWithProgress
UpgradeBehavior: install
ProductCode: '${app}_is1'
Installers:
- Architecture: x64
  InstallerUrl: $url
  InstallerSha256: $sha
Y
  tail installer
} >"$out/$id.installer.yaml"
{
  head defaultLocale
  cat <<Y
PackageLocale: ja-JP
Publisher: chacha260
PublisherUrl: https://github.com/chacha260
PublisherSupportUrl: https://github.com/chacha260/robsidian/issues
PackageName: Robsidian
PackageUrl: https://github.com/chacha260/robsidian
License: MIT
ShortDescription: Obsidian と同じ vault をそのまま扱える、Rust 製の軽いノートアプリ
Tags:
- markdown
- notes
- obsidian
ReleaseNotesUrl: https://github.com/chacha260/robsidian/releases/tag/v$version
Y
  tail defaultLocale
} >"$out/$id.locale.ja-JP.yaml"
{
  head locale
  cat <<Y
PackageLocale: en-US
ShortDescription: A lightweight note-taking app written in Rust that works directly on Obsidian vaults (Japanese UI)
Y
  tail locale
} >"$out/$id.locale.en-US.yaml"
ls "$out"
