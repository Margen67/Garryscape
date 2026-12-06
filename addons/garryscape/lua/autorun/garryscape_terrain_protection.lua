-- SPDX-License-Identifier: AGPL-3.0-or-later
if SERVER then AddCSLuaFile(); end
if game.GetMap():lower() ~= "garryscape" then return; end

---@param player Player
---@param ent Entity
---@return boolean?
local function denyTerrainInteraction(player, ent)
    if IsValid(player) and IsValid(ent) and ent:GetNW2Bool("GarryscapeTerrain") then return false; end
end

for _, event in ipairs({"PlayerUse", "AllowPlayerPickup", "PhysgunPickup", "GravGunPickupAllowed", "GravGunPunt"}) do
    hook.Add(event, "Garryscape.ProtectTerrain", denyTerrainInteraction);
end

hook.Add("CanProperty", "Garryscape.ProtectTerrain", function(ply, property, ent)
    if property ~= "" then return denyTerrainInteraction(ply, ent); end
end);

hook.Add("CanTool", "Garryscape.ProtectTerrain", function(ply, trace, mode)
    if mode == "material" or mode == "colour" or mode == "color" or mode == "remover" then
        return denyTerrainInteraction(ply, trace.Entity);
    end
end);
