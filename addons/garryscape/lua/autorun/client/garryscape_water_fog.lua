-- SPDX-License-Identifier: AGPL-3.0-or-later
local customShader = CreateClientConVar("garryscape_water_shader", "1", true, false, "Use the custom HD water shader.");
local enabled = CreateClientConVar("garryscape_water_fog", "1", true, false, "Render depth-based water fog.");
if game.GetMap():lower() ~= "garryscape" then return; end

local manifest = file.Read("data/garryscape/terrain_preview.json", "GAME");
if not manifest then return; end

---@class GarryscapeWaterFogConfig
---@field waterBounds? number[][]
---@field namespace string
---@field region string
---@field materials {water: boolean}[]
---@field models {model: string, surfaceProp: string}[]
local region = util.JSONToTable(manifest) --[[@as GarryscapeWaterFogConfig?]];
if not region or not region.waterBounds then return; end

local hookId = "Garryscape.WaterFog";

---@type {material: IMaterial, density: number}[]
local materials = {};
---@type table<string, string>
local stockMaterials = {};
---@type table<string, boolean>
local waterModels = {};
for _, entry in ipairs(region.models) do
    if entry.surfaceProp == "water" then waterModels[entry.model] = true; end
end
local directory = "models/garryscape/" .. region.namespace .. "/regions/" .. region.region .. "/";
for index, surface in ipairs(region.materials) do
    if surface.water then
        local name = directory .. (index - 1);
        stockMaterials[name] = name .. "_stock";
        local material = Material(name);
        local density = material:GetFloat("$c1_y");
        if density then materials[#materials + 1] = {material = material, density = density}; end
    end
end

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
    if not GetGlobalBool("GarryscapeModelPreview") and customShader:GetBool() and enabled:GetBool() then return true; end
end);
updateWaterModels();
updateFog();
