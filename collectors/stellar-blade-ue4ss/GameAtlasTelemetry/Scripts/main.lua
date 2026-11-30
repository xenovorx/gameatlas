-- GameAtlas telemetry for Stellar Blade (UE4SS Lua mod). DRAFT: not yet tested in the game.
--
-- Writes a GameAtlas TelemetryFrame (JSON) about 5 times a second with Eve's position,
-- facing and the current world, for `gameatlas --telemetry-file <path>`.
--
-- Install: copy the GameAtlasTelemetry folder to SB/Binaries/Win64/ue4ss/Mods/ and add
-- `GameAtlasTelemetry : 1` to Mods/mods.txt. Under Proton the path is a Windows path:
-- Z:\ is the Linux root. Set GAMEATLAS_TELEMETRY in the launch options to choose it.
--
-- Coordinates: Unreal is Z-up and in centimetres. GameAtlas maps use coords[0] and
-- coords[2] as the map plane with coords[1] as height (OoT is Y-up), so the frame carries
-- [X, Z, Y] in metres.

local UEHelpers = require("UEHelpers")

local INTERVAL_MS = 200

local SUFFIX = "\\.local\\share\\gameatlas\\telemetry\\stellar-blade.json"

local function default_path()
    -- Proton does not pass HOME to the game; Wine's WINEHOMEDIR ("\??\Z:\home\me") may be there.
    local home = os.getenv("HOME")
    if home and home:sub(1, 1) == "/" then
        return "Z:" .. home:gsub("/", "\\") .. SUFFIX
    end
    local wine = os.getenv("WINEHOMEDIR")
    if wine and wine ~= "" then
        return (wine:gsub("^\\%?%?\\", "")) .. SUFFIX
    end
    -- Last resort: next to SB-Win64-Shipping.exe (seen 2026-11-29 under Proton-CachyOS).
    return "gameatlas-telemetry.json"
end

local OUT = os.getenv("GAMEATLAS_TELEMETRY") or default_path()

local function num(v)
    if v ~= v or v == math.huge or v == -math.huge then return "0" end
    return string.format("%.3f", v)
end

local function jstr(s)
    return '"' .. tostring(s):gsub('[%c"\\]', function(c)
        return string.format("\\u%04x", c:byte())
    end) .. '"'
end

local last_err = nil
local function warn_once(msg)
    if msg ~= last_err then
        last_err = msg
        print("[GameAtlasTelemetry] " .. msg .. "\n")
    end
end

local function sample()
    local pc = UEHelpers.GetPlayerController()
    if not pc or not pc:IsValid() then return nil end
    local pawn = pc.Pawn
    if not pawn or not pawn:IsValid() then return nil end
    local loc = pawn:K2_GetActorLocation()
    local rot = pawn:K2_GetActorRotation()
    local world = UEHelpers.GetWorld()
    local scene = world and world:IsValid() and world:GetFName():ToString() or "unknown"
    -- Unreal yaw: 0 = +X, grows toward +Y (clockwise seen from above).
    -- Which way is "map-up" depends on the pack's pictures: Unconfirmed until those exist.
    local yaw = rot.Yaw % 360
    return string.format(
        '{"v":1,"game_id":"stellar-blade","source":"file","ts_ms":%d,' ..
        '"location":{"scene_id":%s,"coords":[%s,%s,%s],"heading_deg":%s},' ..
        '"context":{"ue_yaw":%s,"ue_cm":[%s,%s,%s]}}',
        math.floor(os.time() * 1000), jstr(scene),
        num(loc.X / 100), num(loc.Z / 100), num(loc.Y / 100), num(yaw),
        num(rot.Yaw), num(loc.X), num(loc.Y), num(loc.Z))
end

-- Pack builders need the game's type map (.usmap). UE4SS dumps it on Ctrl+Numpad6, but that key
-- often doesn't reach the game (Moonlight, Wine/Wayland). Creating this file next to
-- SB-Win64-Shipping.exe does the same once; the mod deletes the file.
local DUMP_FLAG = "gameatlas-dump-usmap.flag"
local ticks = 0
local function check_dump_flag()
    ticks = ticks + 1
    if ticks % 5 ~= 0 then return end
    local f = io.open(DUMP_FLAG, "r")
    if not f then return end
    f:close()
    os.remove(DUMP_FLAG)
    print("[GameAtlasTelemetry] " .. DUMP_FLAG .. " found: dumping .usmap\n")
    DumpUSMAP()
end

LoopAsync(INTERVAL_MS, function()
    local ok, err = pcall(check_dump_flag)
    if not ok then warn_once("usmap dump failed: " .. tostring(err)) end
    ExecuteInGameThread(function()
        local ok, frame = pcall(sample)
        if not ok then warn_once("sample failed: " .. tostring(frame)) return end
        if not frame then return end
        -- One write call: the GameAtlas watcher skips a half-written file and reads the next one.
        local f, err = io.open(OUT, "w")
        if not f then warn_once("cannot write " .. OUT .. ": " .. tostring(err)) return end
        f:write(frame)
        f:close()
    end)
    return false -- keep looping
end)

print("[GameAtlasTelemetry] writing " .. OUT .. " every " .. INTERVAL_MS .. " ms\n")
