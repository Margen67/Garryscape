-- SPDX-License-Identifier: AGPL-3.0-or-later
local customShader = CreateClientConVar("garryscape_water_shader", "1", true, false,
    "Use the custom HD water shader.", 0, 1);
local enabled = CreateClientConVar("garryscape_water_fog", "1", true, false, "Render depth-based water fog.", 0, 1);
if game.GetMap():lower() ~= "garryscape" then return; end

local manifest = file.Read("data/garryscape/terrain_preview.json", "GAME");
if not manifest then return; end

---@class GarryscapeWaterFogConfig
---@field waterBounds? number[][]
---@field neighbors? GarryscapePreviewNeighbor[]
---@field namespace string
---@field region string
---@field terrainOnly? boolean
---@field regionSize? number
---@field materials {water: boolean}[]
---@field models {model: string, surfaceProp: string}[]
local region = util.JSONToTable(manifest, true) --[[@as GarryscapeWaterFogConfig?]];
if not region then return; end

local hookId = "Garryscape.WaterFog";
---@type {center: Vector, half: Vector, origin: Vector}[]
local viewBounds = {};

---@param offset Vector
---@param normal Vector
---@param half Vector
---@return boolean
local function outsidePlane(offset, normal, half)
    local extent = math.abs(normal.x) * half.x + math.abs(normal.y) * half.y + math.abs(normal.z) * half.z;
    return normal:Dot(offset) + extent < -1;
end

local function waterInView()
    local view = render.GetViewSetup(true) --[[@as ViewSetup?]];
    if not view or not view.origin or not view.angles or view.ortho or view.offcenter
        or not view.fov or view.fov <= 0 or view.fov >= 180 or not view.aspect or view.aspect <= 0 then
        return true;
    end
    local forward = view.angles:Forward();
    local horizontal = math.tan(math.rad(view.fov / 2));
    local vertical = horizontal / view.aspect;
    local right, up = view.angles:Right(), view.angles:Up();
    local width, height = forward * horizontal, forward * vertical;
    local shift, limit = vector_origin, math.huge;
    if region.terrainOnly and region.regionSize then
        local radius = GetConVar("garryscape_terrain_draw_distance");
        shift = GetGlobalVector("GarryscapeTerrainOffset");
        limit = (radius and radius:GetInt() or 5) * region.regionSize + 1;
    end
    for _, bounds in ipairs(viewBounds) do
        if math.abs(bounds.origin.x + shift.x) <= limit and math.abs(bounds.origin.y + shift.y) <= limit then
            local offset = bounds.center + shift - view.origin;
            local half = bounds.half;
            if not (outsidePlane(offset, forward, half) or outsidePlane(offset, width + right, half)
                or outsidePlane(offset, width - right, half) or outsidePlane(offset, height + up, half)
                or outsidePlane(offset, height - up, half)) then return true; end
        end
    end
    return false;
end

---@type {material: IMaterial, density: number}[]
local materials = {};
---@type table<string, string>
local stockMaterials = {};
---@type table<string, boolean>
local waterModels = {};
---@param config GarryscapeWaterFogConfig
---@param east number
---@param north number
local function addRegion(config, east, north)
    local bounds = config.waterBounds;
    if not bounds then return; end
    local low, high = bounds[1], bounds[2];
    viewBounds[#viewBounds + 1] = {
        center = Vector(east + (low[1] + high[1]) / 2, north + (low[2] + high[2]) / 2, (low[3] + high[3]) / 2 - 12000),
        half = Vector((high[1] - low[1]) / 2, (high[2] - low[2]) / 2, (high[3] - low[3]) / 2),
        origin = Vector(east, north, 0)
    };
    for _, entry in ipairs(config.models) do
        if entry.surfaceProp == "water" or entry.surfaceProp == "slime" then waterModels[entry.model] = true; end
    end
    local directory = "models/garryscape/" .. config.namespace .. "/regions/" .. config.region .. "/";
    for index, surface in ipairs(config.materials) do
        if surface.water then
            local name = directory .. (index - 1);
            stockMaterials[name] = name .. "_stock";
            local material = Material(name);
            local density = material:GetFloat("$c1_y");
            if density then materials[#materials + 1] = {material = material, density = density}; end
        end
    end
end
addRegion(region, 0, 0);
for _, neighbor in ipairs(region.neighbors or {}) do
    local data = file.Read("data/garryscape/regions/" .. neighbor.id .. ".json", "GAME");
    local config = data and util.JSONToTable(data, true) --[[@as GarryscapeWaterFogConfig?]];
    if config then addRegion(config, neighbor.offset[1], neighbor.offset[2]); end
end
if #viewBounds == 0 then return; end

---@param ent Entity
local function updateWaterModel(ent)
    if not IsValid(ent) or not waterModels[ent:GetModel() or ""] then return; end
    for index, name in ipairs(ent:GetMaterials()) do
        local stock = stockMaterials[name];
        if stock then
            local slot = index - 1;
            if not customShader:GetBool() then
                ent:SetSubMaterial(slot, stock);
            elseif ent:GetSubMaterial(slot) == stock then
                ent:SetSubMaterial(slot);
            end
        end
    end
end

local function updateWaterModels()
    for model in pairs(waterModels) do
        for _, ent in ipairs(ents.FindByModel(model)) do updateWaterModel(ent); end
    end
end

local function updateFog()
    local active = customShader:GetBool() and enabled:GetBool();
    for _, surface in ipairs(materials) do
        surface.material:SetFloat("$c1_y", active and surface.density or 0);
    end
end

cvars.AddChangeCallback("garryscape_water_fog", updateFog, hookId);
cvars.AddChangeCallback("garryscape_water_shader", function()
    updateWaterModels();
    updateFog();
end, hookId);
hook.Add("InitPostEntity", "Garryscape.WaterMaterial", updateWaterModels);
hook.Add("NetworkEntityCreated", "Garryscape.WaterMaterial", updateWaterModel);
hook.Add("NeedsDepthPass", hookId, function()
    if not GetGlobalBool("GarryscapeModelPreview") and customShader:GetBool() and enabled:GetBool() and waterInView() then return true; end
end);
updateWaterModels();
updateFog();
