-- SPDX-License-Identifier: AGPL-3.0-or-later
local skybox = CreateClientConVar("garryscape_skybox", "tan", true, false, "Garryscape skybox: tan, black, or disabled.");
local colors = {tan = Color(200, 176, 132), black = color_black};
local function validateSkybox()
    local mode = skybox:GetString();
    if mode ~= "disabled" and not colors[mode] then skybox:Revert(); end
end
cvars.AddChangeCallback("garryscape_skybox", validateSkybox, "Garryscape.SkyboxMode");
validateSkybox();
if game.GetMap():lower() ~= "garryscape" then return; end

local minimum = Vector(-16352, -16352, -14050);
local maximum = Vector(16352, 16352, 16352);
local hookId = "Garryscape.Skybox";
local function update()
    local color = colors[skybox:GetString()];
    if not color then
        hook.Remove("PostDrawOpaqueRenderables", hookId);
        return;
    end
    hook.Add("PostDrawOpaqueRenderables", hookId, function(depth, drawingSkybox, drawing3DSkybox)
        if depth or (drawingSkybox and drawing3DSkybox) then return; end
        render.SetColorMaterial();
        render.CullMode(MATERIAL_CULLMODE_CW);
        render.DrawBox(vector_origin, angle_zero, minimum, maximum, color);
        render.CullMode(MATERIAL_CULLMODE_CCW);
    end);
end
cvars.AddChangeCallback("garryscape_skybox", update, hookId);
update();
