-- gents-desktop: opt-in Hyprland integration for the gents `hyprland` pack.
--
-- Load it from your Hyprland Lua config (after your own binds, so a clash is
-- visible in `hyprctl binds`):
--
--   dofile("/usr/share/gents-desktop/hyprland/gents-desktop.lua")
--
-- What it adds:
--   * Password managers, polkit agents, pinentry and keyring prompts are
--     hidden from every screen capture (screenshots, screen sharing, and the
--     agent). The daemon also refuses to observe or act on them on its own.
--   * SUPER + CTRL + ALT + Escape stops everything the agent is doing, even on
--     the lock screen. The daemon never lets the agent press this chord.
--   * SUPER + CTRL + ALT + G goes to the agent workspace `gents` (a normal
--     workspace in your bar, where the agent works and you watch it); pressing
--     it again there goes back to your previous workspace.
--
-- If you set GENTS_DESKTOP_AGENT_WORKSPACE for the daemon (a name, a number,
-- or special:<name> for the old hidden workspace), set the same value here.
local agent_workspace = "gents"

-- Hyprland regexes are RE2; Lua strings need their backslashes doubled.
local private_windows = {
  "^(1[pP]assword|com\\.onepassword\\.OnePassword)$",
  "^([bB]itwarden)$",
  "^(org\\.keepassxc\\.KeePassXC|KeePassXC|keepassxc)$",
  "^(polkit-gnome-authentication-agent-1|org\\.kde\\.polkit-kde-authentication-agent-1|hyprpolkitagent|lxqt-policykit-agent)$",
  "^([pP]inentry.*|gcr-prompter|[gG]cr-prompter)$",
  "^(org\\.gnome\\.seahorse\\.Application|seahorse)$",
}

for _, class in ipairs(private_windows) do
  hl.window_rule({ match = { class = class }, no_screen_share = true })
end

hl.bind(
  "SUPER + CTRL + ALT + Escape",
  hl.dsp.exec_cmd("gents-desktopd stop --reason 'stop key'"),
  { locked = true, description = "Stop the gents desktop agent" }
)

-- The agent workspace as Hyprland reports it, and how to dispatch to it.
local special = agent_workspace:match("^special:(.+)$")
local selector = agent_workspace
if not special and not agent_workspace:match("^%d+$") then
  selector = "name:" .. agent_workspace:gsub("^name:", "")
end
local reported = agent_workspace:gsub("^name:", "")

hl.bind(
  "SUPER + CTRL + ALT + G",
  function()
    if special then
      hl.dispatch(hl.dsp.workspace.toggle_special(special))
      return
    end
    local ws = hl.get_active_workspace()
    if ws and ws.name == reported then
      hl.dispatch(hl.dsp.focus({ workspace = "previous" }))
    else
      hl.dispatch(hl.dsp.focus({ workspace = selector }))
    end
  end,
  { description = "Go to the gents agent workspace (again: back)" }
)
