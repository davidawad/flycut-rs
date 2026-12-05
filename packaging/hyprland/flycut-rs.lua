-- flycut-rs hotkeys for Hyprland's Lua config (Omarchy). The hyprlang
-- equivalent is flycut-rs.conf next to this file.
--
-- Load it from your Hyprland Lua config, for example:
--   dofile(os.getenv("HOME") .. "/.config/hypr/flycut-rs.lua")
--
-- Hyprland keeps delivering the bind while the bezel is open, so each further
-- V tap with Super+Shift still held runs `ctl show` again, which steps to the
-- next older entry. Releasing the modifiers pastes the selected entry.
hl.bind("SUPER + SHIFT + V", hl.dsp.exec_cmd("flycut-rs ctl show"))

-- In the `flycut` submap, V continues cycling while arrows and digits reach
-- the bezel. Escape cancels; releasing either hotkey modifier restores binds.
-- Keep this name in sync with hyprland.submap in config.json.
hl.define_submap("flycut", function()
  hl.bind("V", hl.dsp.exec_cmd("flycut-rs ctl show"))
  hl.bind("Escape", function()
    hl.dispatch(hl.dsp.exec_cmd("flycut-rs ctl cancel"))
    hl.dispatch(hl.dsp.submap("reset"))
  end)
  for _, key in ipairs({"SHIFT + SUPER_L", "SHIFT + SUPER_R", "SUPER + SHIFT_L", "SUPER + SHIFT_R"}) do
    hl.bind(key, hl.dsp.submap("reset"), { release = true, submap_universal = true })
  end
end)

-- Optional reverse bind: step toward newer entries while the bezel is open
-- (opens at the newest entry otherwise). Pick a free chord, for example:
-- hl.bind("SUPER + SHIFT + C", hl.dsp.exec_cmd("flycut-rs ctl show --reverse"))
