-- Offline check: runs gents-desktop.lua against a stub `hl` and prints what it
-- would register. Usage: lua hyprland/check.lua
local calls = {}
local function rec(name) return function(...) calls[#calls + 1] = { name, ... }; return { name, ... } end end
hl = { window_rule = rec("window_rule"), bind = rec("bind"),
       dsp = { exec_cmd = rec("exec_cmd"), workspace = { toggle_special = rec("toggle_special") } } }
dofile((arg[0]:match("^(.*)/") or ".") .. "/gents-desktop.lua")
local rules, binds = 0, {}
for _, c in ipairs(calls) do
  if c[1] == "window_rule" then
    assert(c[2].no_screen_share == true and type(c[2].match.class) == "string")
    rules = rules + 1
  elseif c[1] == "bind" then
    binds[#binds + 1] = c[2]
  end
end
assert(rules >= 6, "private window rules")
assert(#binds == 2 and binds[1] == "SUPER + CTRL + ALT + Escape", "binds")
print(("ok: %d no_screen_share rules, binds: %s"):format(rules, table.concat(binds, ", ")))
