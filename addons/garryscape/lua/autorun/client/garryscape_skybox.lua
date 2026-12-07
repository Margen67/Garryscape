-- SPDX-License-Identifier: AGPL-3.0-or-later
local skybox = CreateClientConVar("garryscape_skybox", "tan", true, false, "Garryscape skybox: tan, black, or disabled.");
if game.GetMap():lower() ~= "garryscape" then return; end

local colors = {tan = Color(200, 176, 132), black = color_black};
local minimum = Vector(-12288, -12288, -14050);
local maximum = Vector(12288, 12288, 6144);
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
