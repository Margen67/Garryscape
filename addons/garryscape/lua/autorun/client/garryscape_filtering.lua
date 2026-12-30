-- SPDX-License-Identifier: AGPL-3.0-or-later
if game.GetMap():lower() ~= "garryscape" then return; end

-- The shader explicitly samples atlas mips. Keep the packed sampler settings
-- in sync for newly streamed models and changes to the video settings.
---@param ent Entity
local function applyFiltering(ent)
    if not IsValid(ent) or not (ent:GetModel() or ""):match("^models/garryscape/[^/]+/regions/%d+_%d+/") then return; end
    local packed = math.Clamp(GetConVar("mat_forceaniso"):GetInt(), 1, 16);
    if not GetConVar("mat_filtertextures"):GetBool() then packed = packed + 32; end
    if not GetConVar("mat_mipmaptextures"):GetBool() then packed = packed + 64; end
    for _, name in ipairs(ent:GetMaterials()) do
        local mat = Material(name);
        if mat:GetShader() == "LUX_Custom" then
            local scale, flags, size, region = mat:GetVector4D("$psreg_c3");
            if flags then mat:SetVector4D("$psreg_c3", scale, flags < 0 and -packed or packed, size, region); end
        end
    end
end

hook.Add("NetworkEntityCreated", "Garryscape.TerrainFiltering", applyFiltering);
for _, name in ipairs({"mat_forceaniso", "mat_filtertextures", "mat_mipmaptextures"}) do
    cvars.AddChangeCallback(name, function()
        timer.Create("Garryscape.Filtering", 0.1, 1, function()
            for _, ent in ipairs(ents.GetAll()) do applyFiltering(ent); end
        end);
    end, "Garryscape.Filtering");
end
