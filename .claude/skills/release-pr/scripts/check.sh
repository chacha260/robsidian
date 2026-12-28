#!/usr/bin/env bash
# CI の lint と同じ確認と、テストを並列に走らせる。失敗したものだけ出力を見せる
cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." || exit 1
out=$(mktemp -d); trap 'rm -rf "$out"' EXIT
cargo fmt --all --check >"$out/fmt" 2>&1 & fmt=$!
# ビルドの置き場所を分けて、テストと同時に走らせる（同じだと、片方が終わるまで待つ）
CARGO_TARGET_DIR=target/ci cargo clippy -q --workspace --all-targets -- -D warnings >"$out/clippy" 2>&1 & clippy=$!
cargo test -q --workspace >"$out/test" 2>&1 & test=$!
failed=0
for name in fmt clippy test; do
  if wait "${!name}"; then echo "$name: ok"; else echo "$name: 失敗"; tail -60 "$out/$name"; failed=1; fi
done
grep 'test result' "$out/test"
[ $failed = 0 ] && echo "すべて通りました"
exit $failed
