#!/usr/bin/env bash
# Installs gents-desktopd for the current user only, without root.
#
#   packaging/install-user.sh            build from this checkout and install
#   packaging/install-user.sh --binary P install an already built binary P
#   packaging/install-user.sh --uninstall
#
# It writes only into your home directory:
#   ~/.local/bin/gents-desktopd
#   ~/.config/systemd/user/gents-desktopd.service
#   ~/.local/share/gents-desktop/hyprland/gents-desktop.lua   (opt-in snippet)
#
# Nothing here needs root. The daemon uses only per-user interfaces: the
# Hyprland IPC socket, Wayland virtual-input protocols (no /dev/uinput), and the
# session D-Bus (accessibility, notifications). The pack finds the daemon by
# name on the gents runtime's PATH, which includes ~/.local/bin.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ws="$here/../plugins/hyprland"
bin_dir="$HOME/.local/bin"
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
share_dir="${XDG_DATA_HOME:-$HOME/.local/share}/gents-desktop"
bin="$bin_dir/gents-desktopd"

if [[ "${1:-}" == "--uninstall" ]]; then
  systemctl --user disable --now gents-desktopd.service 2>/dev/null || true
  rm -f "$bin" "$unit_dir/gents-desktopd.service"
  rm -rf "$share_dir"
  systemctl --user daemon-reload
  echo "Removed gents-desktopd. Also remove the dofile(...) line from your Hyprland config if you added it."
  exit 0
fi

src=""
if [[ "${1:-}" == "--binary" ]]; then
  src="${2:?--binary needs a path}"
else
  echo "==> Building gents-desktopd (release)…"
  (cd "$ws" && cargo build --release --locked -p gents-desktopd)
  src="$ws/target/release/gents-desktopd"
fi

if pgrep -u "$USER" -x gents-desktopd >/dev/null && ! systemctl --user is-active -q gents-desktopd.service; then
  echo "warning: a gents-desktopd not managed by systemd is running; stop it first if the port clashes." >&2
fi

install -Dm755 "$src" "$bin"

install -d "$unit_dir"
sed "s|^ExecStart=.*|ExecStart=$bin run|" \
  "$ws/crates/gents-desktopd/contrib/gents-desktopd.service" > "$unit_dir/gents-desktopd.service"

install -d "$share_dir/hyprland"
# The snippet's stop key calls the daemon by absolute path, so it works
# whatever PATH Hyprland was started with.
sed "s|exec_cmd(\"gents-desktopd |exec_cmd(\"$bin |" \
  "$here/hyprland/gents-desktop.lua" > "$share_dir/hyprland/gents-desktop.lua"

systemctl --user daemon-reload
systemctl --user enable --now gents-desktopd.service
systemctl --user restart gents-desktopd.service

cat <<MSG

Installed (no root):
  $bin
  $unit_dir/gents-desktopd.service   (running: $(systemctl --user is-active gents-desktopd.service))
  $share_dir/hyprland/gents-desktop.lua

Check it:      $bin doctor
Optional:      add to ~/.config/hypr/hyprland.lua
                 dofile("$share_dir/hyprland/gents-desktop.lua")
               (SUPER+CTRL+ALT+G: go to the agent workspace \`gents\`, again: back;
                SUPER+CTRL+ALT+Escape: stop the agent)
Settings:      systemctl --user edit gents-desktopd
                 Environment=GENTS_DESKTOP_AGENT_WORKSPACE=gents   (name, number or special:<name>)
                 Environment=GENTS_DESKTOP_FOLLOW=0                (do not switch your view)
Uninstall:     $0 --uninstall
MSG
