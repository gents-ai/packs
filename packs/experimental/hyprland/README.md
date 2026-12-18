# hyprland

Lets a gents agent see and use your Hyprland desktop.

- **What it does:** lists windows, captures single windows (even on hidden
  workspaces), reads their accessibility tree, and acts on them. It works in
  its own workspace, `gents`, a normal workspace that shows up in your bar.
- **You watch by default (follow view):** when the agent works in `gents`, your
  view switches there once and stays there; it never switches you back. Go
  back with your usual workspace keys, `hide agent`, or SUPER+CTRL+ALT+G.
  Ask the agent to work "in the background" and it passes `view: background`
  for that call: same workspace, but your view is left alone.
- **Modes:**
  - **`assist`** (default) acts through accessibility, in the background.
  - **`pilot`** uses a real virtual keyboard and pointer, visibly, and stops as
    soon as you touch the mouse or press the stop key.

## How it is built

```
agent ─▶ gents/hyprland (WASM plugin, sandboxed) ──HTTP 127.0.0.1 + token──▶ gents-desktopd
                       └─ tool_calls ─▶ gents/ocr (optional)                   (Rust daemon, your session)
```

- **`plugins/hyprland/`** is one Rust workspace. Its root package is the thin WASM client
  (`source/`), the pack's plugin source. Its `crates/` hold:
  - `desktop-core`: protocol, command grammar, safety policy, snapshots and coordinates;
  - the Hyprland, Wayland and AT-SPI backends;
  - the `gents-desktopd` daemon.
- **The daemon is authoritative.** It runs every safety check and shows the
  confirmation prompts itself, so the agent can never approve its own action.

## Setup

1. Install the daemon, `gents-desktopd`. Both ways put it where the pack finds
   it, by name on the gents runtime's `PATH`.
   - **No root:** run `packaging/install-user.sh`. It builds the daemon and
     installs it to `~/.local/bin`, adds a systemd **user** unit, enables it,
     and puts the opt-in snippet in `~/.local/share/gents-desktop/`.
     `--uninstall` removes all of it.
   - **System package:** `packaging/aur/PKGBUILD` (`makepkg -si`) installs
     to `/usr/bin` and `/usr/lib/systemd/user`. Then run
     `systemctl --user enable --now gents-desktopd`.

   Optional, and recommended: load the Hyprland snippet from your Lua config
   with `dofile(".../gents-desktop/hyprland/gents-desktop.lua")`; the installer
   prints the exact path. It hides password managers from every capture, binds
   SUPER+CTRL+ALT+Escape to stop the agent and SUPER+CTRL+ALT+G to go to its
   workspace `gents` (press it again there to go back). Nothing here needs root: the daemon only uses your Hyprland
   socket, Wayland virtual input (not `/dev/uinput`) and your session D-Bus.
2. Install this pack and wire its `Tools` (`hyprland-desktop`) into an agent.
   OCR is optional: install the `ocr` pack and add `gents/ocr` to the same
   agent's Tools. `observe` with `ocr: true` then reads the window's text;
   without it, `ocr` reports `unavailable` and the rest still works.
3. Run `{"op": "doctor"}`. Accessibility must be on. Apps started before it was
   turned on need a restart. Chromium and Electron need
   `--force-renderer-accessibility`; Qt apps need
   `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`.

## Settings

Set these for the daemon with `systemctl --user edit gents-desktopd`
(`[Service]` → `Environment=…`), then restart it:

| Variable | Default | Meaning |
|---|---|---|
| `GENTS_DESKTOP_AGENT_WORKSPACE` | `gents` | The agent workspace: a name (`gents`), a number (`9`), or `special:<name>` for a hidden special workspace (the old `special:gents` behaviour). Set the same value in the snippet. |
| `GENTS_DESKTOP_FOLLOW` | `1` | `0`: by default do not switch your view; the agent works there silently and pilot gives your window back afterwards. A call with `view: follow` still switches. |
| `GENTS_DESKTOP_PORT` | `18776` | Loopback port (the pack must use the same). |

## Development

The Rust workspace is `plugins/hyprland/`. Its root package is the WASM plugin
(the only default member, which keeps `gents config pack build` fast), so check
everything with `--workspace`:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses bans sources
```

`plugins/hyprland/README.md` documents each crate, the daemon API and the
live checks.

## Privacy and safety

- Password managers, polkit, pinentry and keyring windows are never captured or
  read, and password values are masked.
- Hyprland's `no_screen_share` window rule hides those windows from every
  capture path as well.
- See `plugins/hyprland/TOOL.md` § Safety for what is refused outright and what
  asks you first.

## Requirements

Hyprland 0.55 or later with a Lua config (verified on 0.56.2), Wayland, and
`at-spi2-core`.
