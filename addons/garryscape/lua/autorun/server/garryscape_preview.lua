-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Automate the in-game preview using compiled Source assets only.
if game.GetMap():lower() ~= "garryscape" then return; end
local spawnScenery = CreateConVar("garryscape_spawn_scenery", "1", 0, "Spawn scenery when loading Garryscape.");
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
---@class GarryscapeSceneryPlacement
---@field model string
---@field position number[]
---@field yaw number
---@field slope? number[]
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
---@class GarryscapePreviewConfig
---@field models GarryscapeTerrainModel[]
---@field sourceBounds? number[][]
---@field waterBounds? number[][]
---@field previewModel? string
---@field scenery? GarryscapeSceneryConfig
local config = util.JSONToTable(manifest) --[[@as GarryscapePreviewConfig?]];
if config then
    local bounds = config.sourceBounds;
    if type(bounds) == "table" and type(bounds[2]) == "table" then
        local height = tonumber(bounds[2][3]);
        if height then position = Vector(0, 0, -12000 + height + 1200); end
    end
end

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

---@class GarryscapeWaterleveler
---@field Spawn fun(ply: Player?, mins: Vector, maxs: Vector): number?, string?
---@field RemoveBox fun(id: number)
---@type GarryscapeWaterleveler?
local waterApi;
---@type number?
local waterId;

---@param bounds number[][]
local function spawnWater(bounds)
    waterApi = rawget(_G, "WLWater") --[[@as GarryscapeWaterleveler?]];
    if not waterApi then
        ErrorNoHalt("[Garryscape] Waterleveler is unavailable; terrain water has no volume.\n");
        return;
    end

    local mins, maxs = bounds[1], bounds[2];
    -- The default Waterleveler box draws no surface. The cache mesh provides the visuals.
    local lower = Vector(origin.x + mins[1], origin.y + mins[2], origin.z + mins[3]);
    local upper = Vector(origin.x + maxs[1], origin.y + maxs[2], origin.z + maxs[3]);
    local id, err = waterApi.Spawn(nil, lower, upper);
    waterId = id;
    if not id then ErrorNoHalt("[Garryscape] Waterleveler failed: " .. tostring(err) .. "\n"); end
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

local function spawnTerrain()
    isolatedModel = nil;
    if waterApi and waterId then
        waterApi.RemoveBox(waterId);
        waterId = nil;
    end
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
    if previewing then
        spawnSingleModel(config.scenery and config.scenery.models or {}, selection);
        return;
    end
    for _, entry in ipairs(config.models) do
        local model = entry.model;
        if util.IsValidModel(model) then
            local ent = ents.Create("prop_dynamic_override");
            if IsValid(ent) then
                ent:SetName("garryscape_terrain_preview");
                ent:SetModel(model);
                ent:SetPos(origin);
                ent:SetNW2Bool("GarryscapeTerrain", true);
                ent:SetKeyValue("solid", entry.solid and "6" or "0");
                ent:Spawn();
                ent:DrawShadow(false);
            end
        else
            ErrorNoHalt("[Garryscape] Missing compiled terrain model: " .. model .. "\n");
        end
    end
    if config.waterBounds then spawnWater(config.waterBounds); end
    if spawnScenery:GetBool() and config.scenery then
        ---@type {ent: Entity, heights: number[]}[]
        local ladders = {};
        for _, entry in ipairs(config.scenery.placements) do
            if util.IsValidModel(entry.model) then
                local ent = ents.Create("prop_dynamic_override");
                if IsValid(ent) then
                    local pos = entry.position;
                    ent:SetName("garryscape_terrain_preview");
                    ent:SetModel(entry.model);
                    ent:SetPos(Vector(origin.x + pos[1], origin.y + pos[2], origin.z + pos[3]));
                    local slope = entry.slope or {0, 0};
                    ent:SetAngles(Angle(slope[1], entry.yaw, slope[2]));
                    ent:SetNW2Bool("GarryscapeScenery", true);
                    ent:SetKeyValue("solid", entry.solid and "6" or "0");
                    ent:SetKeyValue("DefaultAnim", "idle");
                    ent:Spawn();
                    ent:DrawShadow(false);
                    if entry.passableToPlayers then ent:SetCollisionGroup(COLLISION_GROUP_PASSABLE_DOOR); end
                    applyPaneAlpha(ent, entry.renderAlpha);
                    if entry.ladder then ladders[#ladders + 1] = {ent = ent, heights = entry.ladder}; end
                end
            else
                ErrorNoHalt("[Garryscape] Missing compiled scenery model: " .. entry.model .. "\n");
            end
        end
        for _, entry in ipairs(ladders) do
            spawnLadder(entry.ent:GetPos(), entry.ent:GetForward(), entry.heights);
        end
        for _, entry in ipairs(config.scenery.ladders or {}) do
            local pos = entry.position;
            local center = Vector(origin.x + pos[1], origin.y + pos[2], origin.z + pos[3]);
            spawnLadder(center, Angle(0, entry.yaw, 0):Forward(), entry.heights);
        end
    end
end

hook.Add("InitPostEntity", "Garryscape.TerrainPreview", spawnTerrain);
hook.Add("PostCleanupMap", "Garryscape.TerrainPreview", function()
    -- Waterleveler clears its volumes during PostCleanupMap.
    timer.Simple(0, spawnTerrain);
end);
