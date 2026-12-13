-- SPDX-License-Identifier: AGPL-3.0-or-later
local skybox = CreateClientConVar("garryscape_skybox", "tan", true, false, "Garryscape skybox: tan, black, or disabled.");
local function validateSkybox()
    local mode = skybox:GetString();
    if mode ~= "tan" and mode ~= "black" and mode ~= "disabled" then skybox:Revert(); end
end
cvars.AddChangeCallback("garryscape_skybox", validateSkybox, "Garryscape.SkyboxMode");
validateSkybox();
if game.GetMap():lower() ~= "garryscape" then return; end

local hookId = "Garryscape.Skybox";
local floorOrigin = Vector(0, 0, -14050);
local floorSize = 32704;
local floorMaterial = Material("skybox/painteddn");
local paintedTan = Vector(0.57758, 0.43415, 0.23074);

---@param ent Entity
local function paintSky(ent)
    local tint = skybox:GetString() == "tan" and paintedTan or vector_origin;
    -- The client-side SkyPaint material proxy reads TopColor and BottomColor from these slots.
    ent:SetDTVector(0, tint);
    ent:SetDTVector(1, tint);
end

local function update()
    for _, ent in ipairs(ents.FindByClass("env_skypaint")) do
        paintSky(ent);
    end
    if skybox:GetString() == "disabled" then
        hook.Remove("PostDrawOpaqueRenderables", hookId);
        return;
    end
    hook.Add("PostDrawOpaqueRenderables", hookId, function(depth, drawingSkybox, drawing3DSkybox)
        if depth or (drawingSkybox and drawing3DSkybox) then return; end
        render.SetMaterial(floorMaterial);
        render.DrawQuadEasy(floorOrigin, vector_up, floorSize, floorSize, color_white, 0);
    end);
end
cvars.AddChangeCallback("garryscape_skybox", update, hookId);
hook.Add("InitPostEntity", hookId, update);
hook.Add("NetworkEntityCreated", hookId, function(ent)
    if ent:GetClass() == "env_skypaint" then paintSky(ent); end
end);
update();
