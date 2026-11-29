-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Stock screenspace_general needs a scoped depth-write override for opaque draws.
AddCSLuaFile();

ENT.Type = "anim";
ENT.Base = "base_anim";
ENT.RenderGroup = RENDERGROUP_BOTH;

if not CLIENT then return; end

local function setting(name)
    local cv = GetConVar(name);
    return cv and cv:GetFloat() or 1;
end

local function updateFiltering(ent)
    local aniso = math.floor(math.Clamp(setting("mat_forceaniso"), 1, 16));
    local noFilter = setting("mat_filtertextures") <= 0 and 32 or 0;
    local noMip = setting("mat_mipmaptextures") <= 0 and 64 or 0;
    local packed = aniso + noFilter + noMip;
    for _, name in ipairs(ent:GetMaterials()) do
        local material = Material(name);
        local water = material:GetInt("$alphablend") == 1;
        material:SetFloat("$c3_y", water and -packed or packed);
    end
end

function ENT:Initialize()
    updateFiltering(self);
end

local function filteringChanged()
    for _, ent in ipairs(ents.FindByClass("garryscape_stock_terrain")) do
        updateFiltering(ent);
    end
end

for _, name in ipairs({"mat_forceaniso", "mat_filtertextures", "mat_mipmaptextures"}) do
    cvars.AddChangeCallback(name, filteringChanged, "GarryscapeStockFiltering");
end

function ENT:Draw(flags)
    render.OverrideDepthEnable(true, true);
    self:DrawModel(flags);
    render.OverrideDepthEnable(false, false);
end

function ENT:DrawTranslucent(flags)
    self:DrawModel(flags);
end
