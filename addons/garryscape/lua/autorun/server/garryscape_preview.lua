-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Automate the in-game preview using compiled Source assets only.
if game.GetMap():lower() ~= "garryscape" then return; end
local spawnScenery = CreateConVar("garryscape_spawn_scenery", "1", 0, "Spawn scenery when loading Garryscape.", 0, 1);
local previewModel = CreateConVar("garryscape_preview_model", "", 0,
    "Preview one installed model by cache ID or full model path. Empty loads the region.");
---@type Entity?
local isolatedModel;
local origin = Vector(0, 0, -12000);
local position = Vector(0, 0, -10400);

local manifest = file.Read("data/garryscape/terrain_preview.json", "GAME") or "";

---@class GarryscapeTerrainModel
---@field model string
---@field solid boolean
---@field renderAlpha? integer
---@field surfaceProp? string
---@class GarryscapeSceneryPlacement
---@field model string
---@field position number[]
---@field yaw number
---@field slope? number[]
---@field collisionOnly? boolean
---@field passableToPlayers? boolean
---@field ladder? number[]
---@field solid boolean
---@field renderAlpha? integer
---@class GarryscapeLadder
---@field position number[]
---@field yaw number
---@field heights number[]
---@class GarryscapeSceneryConfig
---@field placements GarryscapeSceneryPlacement[]
---@field ladders? GarryscapeLadder[]
---@field models? GarryscapeTerrainModel[]
---@class GarryscapePreviewNeighbor
---@field id string
---@field offset number[]
---@class GarryscapePreviewConfig
---@field models GarryscapeTerrainModel[]
---@field sourceBounds? number[][]
---@field waterVolumes? GarryscapeWaterVolume[]
---@field skipCollision? boolean
---@field previewModel? string
---@field scenery? GarryscapeSceneryConfig
---@field neighbors? GarryscapePreviewNeighbor[]
local config = util.JSONToTable(manifest, true) --[[@as GarryscapePreviewConfig?]];
---@type {config: GarryscapePreviewConfig, origin: Vector}[]
local regions = {};
---@type GarryscapeTerrainModel[]
local previewAssets = {};
if config then
    regions[1] = {config = config, origin = origin};
    for _, neighbor in ipairs(config.neighbors or {}) do
        local data = file.Read("data/garryscape/regions/" .. neighbor.id .. ".json", "GAME") or "";
        local region = util.JSONToTable(data, true) --[[@as GarryscapePreviewConfig?]];
        if region then
            regions[#regions + 1] = {
                config = region,
                origin = Vector(neighbor.offset[1], neighbor.offset[2], origin.z)
            };
        else
            ErrorNoHalt("[Garryscape] Missing preview manifest for region " .. neighbor.id .. ".\n");
        end
    end
    local height, extent = nil, 0;
    for _, region in ipairs(regions) do
        local bounds = region.config.sourceBounds;
        if bounds and bounds[2] then
            local top = tonumber(bounds[2][3]);
            if top then height = math.max(height or top, top); end
        end
        extent = math.max(extent, math.abs(region.origin.x), math.abs(region.origin.y));
        for _, entry in ipairs(region.config.scenery and region.config.scenery.models or {}) do
            previewAssets[#previewAssets + 1] = entry;
        end
    end
    if height or extent > 0 then
        position = Vector(0, 0, math.min(16000, origin.z + (height or 0) + 1200 + extent * 2.75));
    end
end
local function validatePreviewModel()
    local selection = previewModel:GetString():Trim():lower();
    if selection == "" or selection == "region" then return; end
    for _, entry in ipairs(previewAssets) do
        if entry.model == selection or entry.model:match("/models/(%d+)/") == selection then return; end
    end
    ErrorNoHalt("[Garryscape] Model is unavailable in this addon: " .. selection .. "\n");
    previewModel:Revert();
end
cvars.AddChangeCallback("garryscape_preview_model", validatePreviewModel, "Garryscape.PreviewModel");
validatePreviewModel();

util.AddNetworkString("Garryscape.ModelLabels");
---@type table<Player, number>
local labelRequests = setmetatable({}, {__mode = "k"});
---@type string?
local compressedLabels;
net.Receive("Garryscape.ModelLabels", function(messageBits, ply)
    if messageBits ~= 0 then return; end
    local now = CurTime();
    if now < (labelRequests[ply] or 0) then return; end
    labelRequests[ply] = now + 2;
    if not compressedLabels then
        local labels = file.Read("data/garryscape/model_labels.json", "GAME") or "[]";
        compressedLabels = util.Compress(labels);
    end
    if not compressedLabels then return; end
    local size = #compressedLabels;
    for offset = 1, size, 60000 do
        local last = math.min(offset + 59999, size);
        local chunk = compressedLabels:sub(offset, last);
        net.Start("Garryscape.ModelLabels");
        net.WriteBool(last == size);
        net.WriteVector(origin);
        net.WriteUInt(#chunk, 16);
        net.WriteData(chunk, #chunk);
        net.Send(ply);
    end
end);

hook.Add("PlayerSpawn", "Garryscape.TerrainPreview", function(ply)
    timer.Simple(0, function()
        if not IsValid(ply) then return; end
        ply:SetMoveType(MOVETYPE_NOCLIP);
        local model = isolatedModel;
        if model and IsValid(model) then
            local center = model:LocalToWorld(model:OBBCenter());
            local distance = math.max(96, (model:OBBMaxs() - model:OBBMins()):Length() * 1.25);
            local eye = center + Vector(1, -1, 0.6):GetNormalized() * distance;
            ply:SetPos(eye - ply:GetViewOffset());
            ply:SetEyeAngles((center - eye):Angle());
        else
            ply:SetPos(position);
            ply:SetEyeAngles(Angle(89, 0, 0));
        end
    end);
end);

---@class GarryscapeWaterVolume
---@field surface number[][]
---@field bottom number

---@class GarryscapeWaterleveler
---@field SpawnHullGroup? fun(ply: Player?, hulls: Vector[][]): number?, string?
---@field RemoveBox fun(id: number)
---@type GarryscapeWaterleveler?
local waterApi;
---@type number[]
local waterIds = {};

local function removeWater()
    if waterApi then
        for _, id in ipairs(waterIds) do waterApi.RemoveBox(id); end
    end
    waterIds = {};
end

---@param volumes GarryscapeWaterVolume[]
---@param regionOrigin Vector
local function spawnWater(volumes, regionOrigin)
    waterApi = rawget(_G, "WLWater") --[[@as GarryscapeWaterleveler?]];
    if not waterApi or not waterApi.SpawnHullGroup then
        ErrorNoHalt("[Garryscape] Waterleveler hull groups are unavailable; terrain water has no volume.\n");
        return;
    end

    -- The cache mesh supplies the visible surface. Waterleveler accepts up to 32 hulls per group.
    local index = 1;
    while index <= #volumes do
        ---@type Vector[][]
        local hulls = {};
        local level = volumes[index].surface[1][3];
        while index <= #volumes and #hulls < 32 and volumes[index].surface[1][3] == level do
            local volume = volumes[index];
            ---@type Vector[]
            local hull = {};
            for _, vertex in ipairs(volume.surface) do
                local east, north = regionOrigin.x + vertex[1], regionOrigin.y + vertex[2];
                hull[#hull + 1] = Vector(east, north, regionOrigin.z + vertex[3]);
                hull[#hull + 1] = Vector(east, north, regionOrigin.z + volume.bottom);
            end
            hulls[#hulls + 1] = hull;
            index = index + 1;
        end
        local id, err = waterApi.SpawnHullGroup(nil, hulls);
        if not id then
            removeWater();
            ErrorNoHalt("[Garryscape] Waterleveler failed: " .. tostring(err) .. "\n");
            return;
        end
        waterIds[#waterIds + 1] = id;
    end
end

---@param ent Entity
---@param alpha integer?
local function applyPaneAlpha(ent, alpha)
    if not alpha then return; end
    ent:SetRenderMode(RENDERMODE_TRANSCOLOR);
    ent:SetColor(Color(255, 255, 255, alpha));
end

---@param assets GarryscapeTerrainModel[]
---@param selection string
local function spawnSingleModel(assets, selection)
    for _, entry in ipairs(assets) do
        local path = entry.model;
        if path == selection or path:match("/models/(%d+)/") == selection then
            if not util.IsValidModel(path) then break; end
            local ent = ents.Create("prop_dynamic_override");
            if not IsValid(ent) then break; end
            ent:SetName("garryscape_terrain_preview");
            ent:SetModel(path);
            ent:SetPos(origin);
            ent:SetNW2Bool("GarryscapeScenery", true);
            ent:SetNW2Int("GarryscapeModelId", tonumber(path:match("/models/(%d+)/")) or -1);
            ent:SetNW2String("GarryscapeSurfaceProp", entry.surfaceProp or "none");
            ent:SetKeyValue("solid", entry.solid and "6" or "0");
            ent:SetKeyValue("DefaultAnim", "idle");
            ent:Spawn();
            ent:DrawShadow(false);
            applyPaneAlpha(ent, entry.renderAlpha);
            isolatedModel = ent;
            return;
        end
    end
    ErrorNoHalt("[Garryscape] Model is unavailable in this addon: " .. selection .. "\n");
end

local playerHullMins, playerHullMaxs = Vector(-16, -16, 0), Vector(16, 16, 72);

---@param from Vector
---@param to Vector
---@return TraceResult
local function tracePlayerHull(from, to)
    return util.TraceHull({
        start = from,
        endpos = to,
        mins = playerHullMins,
        maxs = playerHullMaxs,
        mask = MASK_PLAYERSOLID,
        collisiongroup = COLLISION_GROUP_PLAYER_MOVEMENT,
    });
end

---@param center Vector
---@param outward Vector
---@param heights number[]
local function spawnLadder(center, outward, heights)
    outward.z = 0;
    outward:Normalize();
    local base = center + Vector(0, 0, heights[1]);
    local top = center + Vector(0, 0, heights[2]);
    local offset = outward * 22;
    local clearance = -1;
    local step = Vector(0, 0, 2);
    -- A ladder beside a floor opening can need a smaller offset than one against a wall.
    for _, units in ipairs({22, -22, 16, -16, 12, -12, 9, -9, 6, -6, 5.25, -5.25}) do
        local candidate = outward * units;
        local sweep = tracePlayerHull(base + candidate + step, top + candidate + step);
        if not sweep.StartSolid and sweep.Fraction > clearance then
            offset = candidate;
            clearance = sweep.Fraction;
            if clearance == 1 then break; end
        end
    end
    base = base + offset + step;
    top = top + offset + step;
    local ladder = ents.Create("func_useableladder");
    if not IsValid(ladder) then return; end
    ladder:SetName("garryscape_terrain_preview");
    ladder:SetPos(base);
    ladder:SetKeyValue("point0", string.format("%f %f %f", top.x, top.y, top.z));
    ladder:SetKeyValue("point1", string.format("%f %f %f", base.x, base.y, base.z));
    ladder:Spawn();
    local sideways = Vector(-outward.y, outward.x, 0) * 30;
    local ahead = (offset:Dot(outward) < 0 and -outward or outward) * 32;
    for _, point in ipairs({base, top}) do
        for _, shift in ipairs({ahead, -ahead, sideways, -sideways}) do
            local candidate = point + shift;
            local ground = tracePlayerHull(candidate + Vector(0, 0, 18), candidate - Vector(0, 0, 24));
            if ground.Hit and not ground.StartSolid and ground.HitNormal.z >= 0.7 then
                local exit = ents.Create("info_ladder_dismount");
                if IsValid(exit) then
                    exit:SetName("garryscape_terrain_preview");
                    exit:SetPos(ground.HitPos + Vector(0, 0, 1));
                    exit:Spawn();
                end
            end
        end
    end
    ladder:Activate();
end

---@param region GarryscapePreviewConfig
---@param regionOrigin Vector
---@param ladders {position: Vector, outward: Vector, heights: number[]}[]
local function spawnRegion(region, regionOrigin, ladders)
    for _, entry in ipairs(region.models) do
        local model = entry.model;
        if util.IsValidModel(model) then
            local ent = ents.Create("prop_dynamic_override");
            if IsValid(ent) then
                ent:SetName("garryscape_terrain_preview");
                ent:SetModel(model);
                ent:SetPos(regionOrigin);
                ent:SetNW2Bool("GarryscapeTerrain", true);
                ent:SetKeyValue("solid", entry.solid and "6" or "0");
                ent:Spawn();
                ent:DrawShadow(false);
            end
        else
            ErrorNoHalt("[Garryscape] Missing compiled terrain model: " .. model .. "\n");
        end
    end
    if not region.skipCollision and region.waterVolumes and #region.waterVolumes > 0 then
        spawnWater(region.waterVolumes, regionOrigin);
    end
    if spawnScenery:GetBool() and region.scenery then
        for _, entry in ipairs(region.scenery.placements) do
            if util.IsValidModel(entry.model) then
                local ent = ents.Create("prop_dynamic_override");
                if IsValid(ent) then
                    local pos = entry.position;
                    ent:SetName("garryscape_terrain_preview");
                    ent:SetModel(entry.model);
                    ent:SetPos(Vector(regionOrigin.x + pos[1], regionOrigin.y + pos[2], regionOrigin.z + pos[3]));
                    local slope = entry.slope or {0, 0};
                    ent:SetAngles(Angle(slope[1], entry.yaw, slope[2]));
                    ent:SetNW2Bool("GarryscapeScenery", true);
                    ent:SetKeyValue("solid", entry.solid and "6" or "0");
                    ent:SetKeyValue("DefaultAnim", "idle");
                    ent:Spawn();
                    ent:DrawShadow(false);
                    if entry.passableToPlayers then ent:SetCollisionGroup(COLLISION_GROUP_PASSABLE_DOOR); end
                    if entry.collisionOnly then
                        ent:SetRenderMode(RENDERMODE_NONE);
                    else
                        applyPaneAlpha(ent, entry.renderAlpha);
                    end
                    if entry.ladder then
                        ladders[#ladders + 1] = {
                            position = ent:GetPos(), outward = ent:GetForward(), heights = entry.ladder
                        };
                    end
                end
            else
                ErrorNoHalt("[Garryscape] Missing compiled scenery model: " .. entry.model .. "\n");
            end
        end
        for _, entry in ipairs(region.scenery.ladders or {}) do
            local pos = entry.position;
            ladders[#ladders + 1] = {
                position = Vector(regionOrigin.x + pos[1], regionOrigin.y + pos[2], regionOrigin.z + pos[3]),
                outward = Angle(0, entry.yaw, 0):Forward(), heights = entry.heights
            };
        end
    end
end

local function spawnTerrain()
    isolatedModel = nil;
    removeWater();
    for _, ent in ipairs(ents.FindByName("garryscape_terrain_preview")) do
        ent:Remove();
    end
    if not config or not config.models then
        ErrorNoHalt("[Garryscape] Missing terrain preview manifest; convert the region again.\n");
        return;
    end
    local selection = previewModel:GetString():Trim():lower();
    if selection == "" then selection = config.previewModel or ""; end
    local previewing = selection ~= "" and selection ~= "region";
    SetGlobalBool("GarryscapeModelPreview", previewing);
    SetGlobalBool("GarryscapeSceneryVisible", not previewing and spawnScenery:GetBool());
    if previewing then
        spawnSingleModel(previewAssets, selection);
        return;
    end
    ---@type {position: Vector, outward: Vector, heights: number[]}[]
    local ladders = {};
    for _, region in ipairs(regions) do
        spawnRegion(region.config, region.origin, ladders);
    end
    for _, ladder in ipairs(ladders) do
        spawnLadder(ladder.position, ladder.outward, ladder.heights);
    end
end

hook.Add("InitPostEntity", "Garryscape.TerrainPreview", spawnTerrain);
hook.Add("PostCleanupMap", "Garryscape.TerrainPreview", function()
    -- Waterleveler clears its volumes during PostCleanupMap.
    timer.Simple(0, spawnTerrain);
end);
