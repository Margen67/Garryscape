-- SPDX-License-Identifier: AGPL-3.0-or-later
if not game.SinglePlayer() or game.GetMap() ~= "garryscape" then return end

local class = "lumbridge_terrain_collision_probe"
local origin = Vector(0, 0, -12000)
local directory = "models/garryscape/2009scape/regions/50_50/"
local surfaces = {"concrete", "dirt", "grass", "gravel", "tile", "water", "wood"}
local reportPath = "garryscape/dmx_terrain_collision_test.txt"
local report = {}
local clientPhysics = {}
local terrain = {}
local triangleCount = 0
local setupSeconds = 0

local function log(line)
    print("[Lua terrain test] " .. line)
    if not SERVER then return end
    report[#report + 1] = line
    file.CreateDir("garryscape")
    file.Write(reportPath, table.concat(report, "\n") .. "\n")
end

local function makeBaked(entity)
    entity:PhysicsDestroy()
    entity:PhysicsInitStatic(SOLID_VPHYSICS)
    entity:SetMoveType(MOVETYPE_NONE)
    entity:SetSolid(SOLID_VPHYSICS)
    return entity:GetPhysicsObject()
end

local function readMesh(surface)
    local path = "garryscape_probe/" .. surface .. ".dmx"
    local dmx = assert(file.Read(path, "GAME"), path)
    local function values(field, kind)
        local pattern = '"' .. field .. '"%s+"' .. kind .. '_array"%s*%[([^%]]*)%]'
        return string.gmatch(assert(string.match(dmx, pattern), field), '"([^"]+)"')
    end

    local points = {}
    for position in values("positions", "vector3") do
        local x, y, z = string.match(position, "^(%S+) (%S+) (%S+)$")
        points[#points + 1] = {pos = Vector(-assert(tonumber(y)), assert(tonumber(x)), assert(tonumber(z)))}
    end
    local count = 0
    for index in values("positionsIndices", "int") do
        assert(tonumber(index) == count, "Expected identity DMX indices")
        count = count + 1
    end
    assert(count == #points)
    local faces, mesh = {}, {}
    for index in values("faces", "int") do
        faces[#faces + 1] = assert(tonumber(index))
    end

    local function triangle(a, b, c)
        mesh[#mesh + 1] = assert(points[a])
        mesh[#mesh + 1] = assert(points[b])
        mesh[#mesh + 1] = assert(points[c])
    end

    -- collision_body writes a connector, a top fan and (for prisms) a bottom fan.
    -- Replace the connector with closed side walls for the triangle mesh.
    local cursor, top = 1, 1
    while cursor <= #faces do
        local bottom = faces[cursor + 1] + 1
        local n = bottom - top
        assert(faces[cursor] == top - 1 and faces[cursor + 2] == top and n >= 3)
        cursor = cursor + 4 * (n - 1)
        local prism = faces[cursor] == bottom - 1
        for i = 1, n - 2 do
            triangle(top, top + i, top + i + 1)
            if prism then triangle(bottom, bottom + i + 1, bottom + i) end
        end
        for i = 0, n - 1 do
            local j = (i + 1) % n
            if prism then
                triangle(top + i, bottom + i, bottom + j)
                triangle(top + i, bottom + j, top + j)
            else
                triangle(top + i, bottom, top + j)
            end
        end
        if prism then cursor = cursor + 4 * (n - 2) end
        top = bottom + (prism and n or 1)
    end
    assert(cursor == #faces + 1 and top == #points + 1 and #mesh > 0)
    return mesh
end

local function makeMesh(entity, surface)
    local started = SysTime()
    local mesh = readMesh(surface)
    entity:PhysicsDestroy()
    assert(entity:PhysicsFromMesh(mesh, surface), "PhysicsFromMesh failed for " .. surface)
    entity:SetMoveType(MOVETYPE_NONE)
    entity:SetSolid(SOLID_VPHYSICS)
    entity:EnableCustomCollisions(true)
    entity:GetPhysicsObject():EnableMotion(false)
    return #mesh / 3, SysTime() - started
end

local definition = {Type = "anim", Base = "base_anim", RenderGroup = RENDERGROUP_BOTH}
function definition:Draw()
    self:DrawModel()
end
scripted_ents.Register(definition, class)

if CLIENT then
    net.Receive("LumbridgeTerrainProbeVerify", function()
        local validated = 0
        local triangles = 0
        local rounds = 0
        timer.Create("LumbridgeTerrainProbeClient", 0.15, 20, function()
            rounds = rounds + 1
            for _, entity in ipairs(ents.FindByClass(class)) do
                local surface = string.match(entity:GetModel() or "", "/([^/]+)%.mdl$")
                if surface and surface ~= "water" and not clientPhysics[entity] then
                    clientPhysics[entity] = true
                    local ok, count = pcall(makeMesh, entity, surface)
                    if ok then
                        validated = validated + 1
                        triangles = triangles + count
                    else
                        log(tostring(count))
                    end
                end
            end
            if validated == 6 or rounds == 20 then
                timer.Remove("LumbridgeTerrainProbeClient")
                local traceStart = LocalPlayer():GetPos() + Vector(0, 0, 96)
                local trace = util.TraceHull({
                    start = traceStart,
                    endpos = traceStart - Vector(0, 0, 220),
                    mins = Vector(-16, -16, 0),
                    maxs = Vector(16, 16, 72),
                    mask = MASK_PLAYERSOLID,
                    filter = function(entity) return entity:GetClass() == class end
                })
                net.Start("LumbridgeTerrainProbeVerify")
                net.WriteUInt(validated, 4)
                net.WriteUInt(triangles, 24)
                net.WriteBool(IsValid(trace.Entity) and trace.Entity:GetClass() == class)
                net.SendToServer()
            end
        end)
    end)
    return
end

util.AddNetworkString("LumbridgeTerrainProbeVerify")
net.Receive("LumbridgeTerrainProbeVerify", function(_, player)
    if not player:IsListenServerHost() then return end
    local count, triangles, hit = net.ReadUInt(4), net.ReadUInt(24), net.ReadBool()
    log(string.format("Client: %d of 6 Lua colliders, %d triangles, local player-sized trace hit: %s.",
        count, triangles, tostring(hit)))
end)

local function isTerrain(entity)
    return entity:GetClass() == class
end

local function traceAt(x, y, hull)
    local trace = {
        start = origin + Vector(x, y, 750),
        endpos = origin + Vector(x, y, -200),
        mask = MASK_PLAYERSOLID,
        filter = isTerrain
    }
    if hull then
        trace.mins = Vector(-16, -16, 0)
        trace.maxs = Vector(16, 16, 72)
        trace = util.TraceHull(trace)
    else
        trace = util.TraceLine(trace)
    end
    return IsValid(trace.Entity) and isTerrain(trace.Entity) and trace.HitPos.z or false
end

local function sample(hull)
    local heights = {}
    for x = -1300, 1300, 100 do
        for y = -1300, 1300, 100 do
            heights[#heights + 1] = traceAt(x + 7, y + 11, hull)
        end
    end
    return heights
end

local function compare(label, before, after)
    local bakedHits, luaHits, toggles, moved, maxDelta = 0, 0, 0, 0, 0
    for i, expected in ipairs(before) do
        local height = after[i]
        if expected then bakedHits = bakedHits + 1 end
        if height then luaHits = luaHits + 1 end
        if expected and height then
            local delta = math.abs(expected - height)
            if delta > 0.5 then moved = moved + 1 end
            maxDelta = math.max(maxDelta, delta)
        elseif expected ~= height then
            toggles = toggles + 1
        end
    end
    log(string.format("%s: %d probes, %d baked hits, %d Lua hits, %d hit/miss changes, %d common hits shifted >0.5 HU, max common delta %.3f HU.",
        label, #before, bakedHits, luaHits, toggles, moved, maxDelta))
end

local ready = false
local placed = {}
local function dropPlayer(player)
    if not ready or not IsValid(player) or placed[player] then return end
    local x, y = 207, -389
    local floor = traceAt(x, y, true)
    if not floor then return end
    placed[player] = true
    player:SetPos(Vector(x, y, floor + 56))
    player:SetEyeAngles(Angle(12, 18, 0))
    player:SetMoveType(MOVETYPE_WALK)
    net.Start("LumbridgeTerrainProbeVerify")
    net.Send(player)
    timer.Simple(1.5, function()
        if not IsValid(player) then return end
        local ground = player:GetGroundEntity()
        log(string.format("Player landing: grounded=%s, on Lua terrain=%s, feet %.2f HU above trace.",
            tostring(player:OnGround()), tostring(IsValid(ground) and isTerrain(ground)), player:GetPos().z - floor))
    end)
end

local function run()
    for _, surface in ipairs(surfaces) do
        local entity = ents.Create(class)
        assert(IsValid(entity))
        entity:SetModel(directory .. surface .. ".mdl")
        entity:SetPos(origin)
        entity:Spawn()
        entity:DrawShadow(false)
        if surface == "water" then
            entity:SetSolid(SOLID_NONE)
        else
            assert(IsValid(makeBaked(entity)), "Missing baseline for " .. surface)
            terrain[surface] = entity
        end
    end

    local lines = sample(false)
    local baselineHulls = sample(true)
    for _, surface in ipairs(surfaces) do
        local entity = terrain[surface]
        if IsValid(entity) then
            local triangles, seconds = makeMesh(entity, surface)
            triangleCount = triangleCount + triangles
            setupSeconds = setupSeconds + seconds
            log(string.format("%s: %d triangles", surface, triangles))
        end
    end
    log(string.format("Lua colliders: 6, triangles: %d, build: %.2f ms.", triangleCount, setupSeconds * 1000))
    compare("Downward line traces", lines, sample(false))
    compare("Downward player-sized hull traces", baselineHulls, sample(true))
    ready = true
    for _, player in ipairs(player.GetHumans()) do dropPlayer(player) end
end

local function runSafely()
    local ok, err = xpcall(run, debug.traceback)
    if not ok then log(err) end
end

hook.Add("InitPostEntity", class, function() timer.Simple(0.75, runSafely) end)
hook.Add("PlayerSpawn", class, function(player)
    timer.Simple(1.0, function() dropPlayer(player) end)
end)
