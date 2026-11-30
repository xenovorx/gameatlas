-- GameAtlas telemetry for Stellar Blade (UE4SS Lua mod).
--
-- Writes a GameAtlas TelemetryFrame (JSON) about 5 times a second with Eve's position,
-- facing and the current world, for `gameatlas --telemetry-file <path>`.
--
-- Install: copy the GameAtlasTelemetry folder to SB/Binaries/Win64/ue4ss/Mods/ and add
-- `GameAtlasTelemetry : 1` to Mods/mods.txt. Under Proton the path is a Windows path:
-- Z:\ is the Linux root. Set GAMEATLAS_TELEMETRY in the launch options to choose it.
--
-- Coordinates: Unreal is Z-up and in centimetres. GameAtlas maps use coords[0] (right) and
-- coords[2] as the map plane with coords[1] as height, and the game's map has world +Y to the
-- right and +X up. So the frame carries [Y, Z, X] in metres, for a pack with north "+z".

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
    -- Unreal yaw: 0 = +X (map up), grows toward +Y (map right): already clockwise from map-up.
    local yaw = rot.Yaw % 360
    return string.format(
        '{"v":1,"game_id":"stellar-blade","source":"file","ts_ms":%d,' ..
        '"location":{"scene_id":%s,"coords":[%s,%s,%s],"heading_deg":%s},' ..
        '"context":{"ue_yaw":%s,"ue_cm":[%s,%s,%s]}}',
        math.floor(os.time() * 1000), jstr(scene),
        num(loc.Y / 100), num(loc.Z / 100), num(loc.X / 100), num(yaw),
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

-- Loading screens. UE4SS runs an ExecuteInGameThread callback on whichever thread next calls into
-- the engine; during a loading screen that can be the loading-screen thread, and reading the pawn
-- there while the level is swapped crashed the game (2026-11-30, SlateLoadingThread). So nothing
-- is sampled from the start of a map load until a few seconds after it.
-- Both guards give up if they never let go, so a UE4SS quirk can't silence the mod for good.
local SETTLE_TICKS = 25 -- 5 s
local LOAD_TIMEOUT_TICKS = 300 -- 60 s without the "load finished" hook
local THREAD_CHECK_TRIES = 25
local loading = false
local loading_ticks = 0
local settle = 0

local function log(msg) print("[GameAtlasTelemetry] " .. msg .. "\n") end

local hooked, hook_err = pcall(function()
    RegisterLoadMapPreHook(function()
        loading, loading_ticks = true, 0
        log("map load started")
    end)
    RegisterLoadMapPostHook(function()
        loading, settle = false, SETTLE_TICKS
        log("map load finished")
    end)
end)
if not hooked then warn_once("no map load hooks: " .. tostring(hook_err)) end

local seen_game_thread, refused = false, 0
local function on_game_thread()
    if not IsInGameThread then return true end
    if IsInGameThread() then
        seen_game_thread = true
        return true
    end
    if seen_game_thread then return false end
    -- It has never said yes: this build's answer can't be trusted.
    refused = refused + 1
    if refused == THREAD_CHECK_TRIES then log("IsInGameThread is never true here: ignoring it") end
    return refused >= THREAD_CHECK_TRIES
end

LoopAsync(INTERVAL_MS, function()
    if loading then
        loading_ticks = loading_ticks + 1
        if loading_ticks < LOAD_TIMEOUT_TICKS then return false end
        loading = false
        log("no end of the map load seen: sampling again")
    end
    if settle > 0 then
        settle = settle - 1
        return false
    end
    local ok, err = pcall(check_dump_flag)
    if not ok then warn_once("usmap dump failed: " .. tostring(err)) end
    ExecuteInGameThread(function()
        -- Checked again here: a load may have started since the callback was queued.
        if loading or not on_game_thread() then return end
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
