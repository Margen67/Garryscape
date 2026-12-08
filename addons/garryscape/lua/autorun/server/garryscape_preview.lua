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
---@field solid boolean
---@field renderAlpha? integer
---@class GarryscapeSceneryConfig
---@field placements GarryscapeSceneryPlacement[]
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
            applyPaneAlpha(ent, entry.renderAlpha);
            isolatedModel = ent;
            return;
        end
    end
    ErrorNoHalt("[Garryscape] Model is unavailable in this addon: " .. selection .. "\n");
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
                    if entry.passableToPlayers then ent:SetCollisionGroup(COLLISION_GROUP_PASSABLE_DOOR); end
                    applyPaneAlpha(ent, entry.renderAlpha);
                end
            else
                ErrorNoHalt("[Garryscape] Missing compiled scenery model: " .. entry.model .. "\n");
            end
        end
    end
end

hook.Add("InitPostEntity", "Garryscape.TerrainPreview", spawnTerrain);
hook.Add("PostCleanupMap", "Garryscape.TerrainPreview", function()
    -- Waterleveler clears its volumes during PostCleanupMap.
    timer.Simple(0, spawnTerrain);
end);
