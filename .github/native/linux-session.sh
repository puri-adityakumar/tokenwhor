#!/usr/bin/env bash
set -euo pipefail

: "${NATIVE_EVIDENCE:?Set NATIVE_EVIDENCE to the output directory}"
mkdir -p "$NATIVE_EVIDENCE"
session_dir=$(mktemp -d)
trap 'kill "${panel_pid:-}" "${wm_pid:-}" 2>/dev/null || true; rm -rf "$session_dir"' EXIT

export XDG_CONFIG_HOME="$session_dir/config"
export XDG_RUNTIME_DIR="$session_dir/runtime"
export XDG_SESSION_TYPE=x11
export GDK_BACKEND=x11
export GDK_SCALE=1
export GDK_DPI_SCALE=1
export LIBGL_ALWAYS_SOFTWARE=1
export GPUI_X11_SCALE_FACTOR=1.125
export OMP_THREAD_LIMIT=1
unset WAYLAND_DISPLAY
mkdir -m 700 "$XDG_RUNTIME_DIR"
# A single, fixed-width notification area makes its first icon target predictable.
panel_config="$XDG_CONFIG_HOME/xfce4/xfconf/xfce-perchannel-xml"
mkdir -p "$panel_config"
cp .github/native/xfce4-panel.xml "$panel_config/"
# xfconfd is started by the session bus, whose environment predates Xvfb
# and this isolated configuration directory.
dbus-update-activation-environment DISPLAY XAUTHORITY XDG_CONFIG_HOME XDG_RUNTIME_DIR
xfwm4 --compositor=off >"$NATIVE_EVIDENCE/xfwm4.log" 2>&1 &
wm_pid=$!
xfce4-panel --disable-wm-check >"$NATIVE_EVIDENCE/xfce4-panel.log" 2>&1 &
panel_pid=$!

# Wait for the WM and the notification host before running the smoke test.
deadline=$((SECONDS + 10))
until xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id #' &&
    gdbus call --session --dest org.kde.StatusNotifierWatcher \
      --object-path /StatusNotifierWatcher \
      --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierWatcher \
      IsStatusNotifierHostRegistered 2>/dev/null | grep -q true; do
  if (( SECONDS >= deadline )); then
    echo "Timed out waiting for the XFCE window manager and notification host." >&2
    exit 1
  fi
  sleep 0.1
done

python .github/native/smoke.py --bin-dir "${1:-target/release}" --evidence "$NATIVE_EVIDENCE"
