-- SPDX-License-Identifier: AGPL-3.0-or-later
local enabled = CreateClientConVar("garryscape_water_fog", "1", true, false, "Render depth-based water fog.");
if game.GetMap():lower() ~= "garryscape" then return; end

---@class GarryscapeWaterFogConfig
---@field waterBounds? number[][]
---@field namespace string
---@field region string
---@field materials {water: boolean}[]
local manifest = file.Read("data/garryscape/terrain_preview.json", "GAME");
if not manifest then return; end
local region = util.JSONToTable(manifest) --[[@as GarryscapeWaterFogConfig?]];
if not region or not region.waterBounds then return; end

local hookId = "Garryscape.WaterFog";

---@type {material: IMaterial, density: number}[]
local materials = {};
local directory = "models/garryscape/" .. region.namespace .. "/regions/" .. region.region .. "/";
for index, surface in ipairs(region.materials) do
    if surface.water then
        local material = Material(directory .. (index - 1));
        local density = material:GetFloat("$c1_y");
        if density then materials[#materials + 1] = {material = material, density = density}; end
    end
end

local function updateFog()
    local active = enabled:GetBool();
    for _, surface in ipairs(materials) do
        surface.material:SetFloat("$c1_y", active and surface.density or 0);
    end
end

cvars.AddChangeCallback("garryscape_water_fog", updateFog, hookId);
hook.Add("NeedsDepthPass", hookId, function()
    if enabled:GetBool() then return true; end
end);
updateFog();
