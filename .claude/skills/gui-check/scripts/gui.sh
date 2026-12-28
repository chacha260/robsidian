# Robsidian の画面を Xvfb で動かすための関数（使い方は ../SKILL.md）。source して使う
ROB_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)
ROB_BIN=${ROB_BIN:-$ROB_ROOT/target/debug/robsidian}

gui_start() { # <画面番号> <vault> [設定のJSON]
  local vault
  vault=$(cd "$2" && pwd) || return 1
  GUI_DIR=$(mktemp -d); GUI_LOG=$GUI_DIR/log
  mkdir -p "$GUI_DIR/robsidian"
  echo "${3:-{\}}" > "$GUI_DIR/robsidian/config.json"
  Xvfb ":$1" -screen 0 1280x800x24 >/dev/null 2>&1 &
  GUI_XVFB=$!
  export DISPLAY=":$1"
  for _ in $(seq 50); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.1; done
  LIBGL_ALWAYS_SOFTWARE=1 XDG_CONFIG_HOME=$GUI_DIR "$ROB_BIN" "$vault" >"$GUI_LOG" 2>&1 &
  GUI_APP=$!
  GUI_WIN=
  for _ in $(seq 60); do
    GUI_WIN=$(xdotool search --onlyvisible --pid "$GUI_APP" 2>/dev/null | head -1)
    [ -n "$GUI_WIN" ] && break
    sleep 0.25
  done
  if [ -z "$GUI_WIN" ]; then echo "窓が出ませんでした" >&2; cat "$GUI_LOG" >&2; gui_stop; return 1; fi
  sleep 1.5
  xdotool windowfocus "$GUI_WIN"
}
gui_key() { xdotool windowfocus "$GUI_WIN"; xdotool key "$@"; }
gui_type() { xdotool windowfocus "$GUI_WIN"; xdotool type --delay 30 -- "$1"; }
gui_click() { xdotool mousemove "$1" "$2"; sleep 0.1; xdotool click 1; }
gui_shot() { import -window root "$1"; }
gui_stop() {
  kill "$GUI_APP" 2>/dev/null; wait "$GUI_APP" 2>/dev/null
  kill "$GUI_XVFB" 2>/dev/null; wait "$GUI_XVFB" 2>/dev/null
  if grep -q panicked "$GUI_LOG"; then echo "パニックしました" >&2; grep -A5 panicked "$GUI_LOG" >&2; return 1; fi
}
