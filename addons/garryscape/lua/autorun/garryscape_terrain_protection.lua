-- SPDX-License-Identifier: AGPL-3.0-or-later
if SERVER then AddCSLuaFile(); end
if game.GetMap():lower() ~= "garryscape" then return; end

---@param ent Entity?
---@return boolean
local function isTerrain(ent)
    return ent ~= nil and IsValid(ent) and ent:GetNW2Bool("GarryscapeTerrain");
end

---@param player Player
---@param ent Entity
---@return boolean?
local function denyTerrainInteraction(player, ent)
    if IsValid(player) and isTerrain(ent) then return false; end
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

if CLIENT then
    -- Keep the stock context-menu behavior for props and other entities.
    local openEntityMenu = properties.OpenEntityMenu;
    ---@diagnostic disable-next-line: name-style-check, duplicate-set-field
    properties.OpenEntityMenu = function(ent, trace)
        if isTerrain(ent) then
            Derma_Message(ent:GetModel() or "Unknown model", "Terrain model", "#dialog.ok");
            return;
        end
        openEntityMenu(ent, trace);
    end;

    local haloHooks = hook.GetTable().PreDrawHalos --[[@as table<string, fun()>?]];
    local showHover = haloHooks and haloHooks.PropertiesHover;
    if showHover then
        hook.Add("PreDrawHalos", "PropertiesHover", function()
            local panel = vgui.GetHoveredPanel();
            if IsValid(panel) and panel:IsWorldClicker() and IsValid(LocalPlayer()) then
                local ent = properties.GetHovered(MainEyePos(), LocalPlayer():GetAimVector());
                if isTerrain(ent) then return; end
            end
            showHover();
        end);
    end
end
