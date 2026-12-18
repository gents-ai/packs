-- Offline check: runs gents-desktop.lua against a stub `hl` and prints what it
-- would register, then presses the agent-workspace bind both ways.
-- Usage: lua hyprland/check.lua
local calls, dispatched, active = {}, {}, "4"
local function rec(name) return function(...) calls[#calls + 1] = { name, ... }; return { name, ... } end end
hl = { window_rule = rec("window_rule"), bind = rec("bind"),
       dispatch = function(d) dispatched[#dispatched + 1] = d end,
       get_active_workspace = function() return { name = active } end,
       dsp = { exec_cmd = rec("exec_cmd"), focus = rec("focus"),
               workspace = { toggle_special = rec("toggle_special") } } }
dofile((arg[0]:match("^(.*)/") or ".") .. "/gents-desktop.lua")
local rules, binds, go = 0, {}, nil
for _, c in ipairs(calls) do
  if c[1] == "window_rule" then
    assert(c[2].no_screen_share == true and type(c[2].match.class) == "string")
    rules = rules + 1
  elseif c[1] == "bind" then
    binds[#binds + 1] = c[2]
    if c[2] == "SUPER + CTRL + ALT + G" then go = c[3] end
  end
end
assert(rules >= 6, "private window rules")
assert(#binds == 2 and binds[1] == "SUPER + CTRL + ALT + Escape", "binds")
assert(type(go) == "function", "the agent-workspace bind is a function")
go()
assert(dispatched[1][1] == "focus" and dispatched[1][2].workspace == "name:gents", "go to name:gents")
active = "gents"
go()
assert(dispatched[2][1] == "focus" and dispatched[2][2].workspace == "previous", "back to previous")
print(("ok: %d no_screen_share rules, binds: %s; agent bind: name:gents, then previous"):format(rules, table.concat(binds, ", ")))
