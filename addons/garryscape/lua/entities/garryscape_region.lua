-- SPDX-License-Identifier: AGPL-3.0-or-later
if SERVER then AddCSLuaFile(); end

-- Garry's Mod requires these entity fields and hook names.
---@diagnostic disable: name-style-check
ENT.Type = "anim";
ENT.Base = "base_anim";
ENT.PrintName = "Garryscape terrain";
ENT.PhysgunDisabled = true;
ENT.DoNotDuplicate = true;

function ENT:GravGunPickupAllowed()
    return false;
end

function ENT:GravGunPunt()
    return false;
end

function ENT:CanProperty()
    return false;
end

function ENT:CanTool(_, _, mode)
    if mode == "material" or mode == "colour" or mode == "color" or mode == "remover" then return false; end
end

---@diagnostic enable: name-style-check
---@param player Player
---@param ent Entity
---@return boolean?
local function denyTerrainUse(player, ent)
    if IsValid(player) and IsValid(ent) and ent:GetClass() == "garryscape_region" then return false; end
end

hook.Add("PlayerUse", "Garryscape.TerrainUse", denyTerrainUse);
hook.Add("AllowPlayerPickup", "Garryscape.TerrainUse", denyTerrainUse);

---@param ent Entity
---@param model string
local function initializeCollision(ent, model)
    local modelStem = model:match("^models/garryscape/([%w_/%-]+)%.mdl$") --[[@as string?]];
    if not modelStem then return; end

    local surfaceProp = modelStem:match("/([%w_]+)$") --[[@as string?]];
    if not surfaceProp then return; end
    ent:SetMoveType(MOVETYPE_NONE);
    if surfaceProp == "water" then
        ent:SetSolid(SOLID_NONE);
        return;
    end

    local path = "data/garryscape/collision/" .. modelStem .. ".json";
    local json = file.Read(path, "GAME");
    local positions = util.JSONToTable(json or "", true) --[[@as number[][]?]];
    if not positions or #positions == 0 or #positions % 3 ~= 0 then
        ErrorNoHalt("[Garryscape] Missing or invalid terrain collision: " .. path .. "\n");
        return;
    end
    ---@type Vector[]
    local vertices = {};
    for index, point in ipairs(positions) do
        vertices[index] = Vector(point[1], point[2], point[3]);
    end
    if not ent:PhysicsFromMesh(vertices, surfaceProp) then
        ErrorNoHalt("[Garryscape] Failed to create terrain collision: " .. model .. "\n");
        return;
    end
    ent:SetSolid(SOLID_VPHYSICS);
    ent:EnableCustomCollisions();
    local phys = ent:GetPhysicsObject();
    if IsValid(phys) then phys:EnableMotion(false); end
end

---@diagnostic disable: name-style-check
if SERVER then
    function ENT:Initialize()
        local model = self:GetModel();
        if model then initializeCollision(self, model); end
        self:DrawShadow(false);
    end
else
    function ENT:Think()
        local model = self:GetModel();
        if model and model ~= "" and model ~= self.garryscapeCollisionModel then
            self.garryscapeCollisionModel = model;
            initializeCollision(self, model);
        end
    end
end
