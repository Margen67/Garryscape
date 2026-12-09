-- SPDX-License-Identifier: AGPL-3.0-or-later
---@type ConVar?
local terrainGlow;
---@type ConVar?
local sceneryGlow;
---@type ConVar?
local modelLabels;
if CLIENT then
    terrainGlow = CreateClientConVar("garryscape_glow_terrain", "0", true, false);
    sceneryGlow = CreateClientConVar("garryscape_glow_models", "0", true, false);
    modelLabels = CreateClientConVar("garryscape_model_ids", "0", true, false);
    hook.Add("AddToolMenuCategories", "Garryscape.Settings", function()
        spawnmenu.AddToolCategory("Utilities", "Garryscape", "Garryscape");
    end);
    hook.Add("PopulateToolMenu", "Garryscape.Settings", function()
        ---@diagnostic disable-next-line: deprecated
        spawnmenu.AddToolMenuOption("Utilities", "Garryscape", "GarryscapeSettings", "Settings", "", "", function(panel)
            panel:CheckBox("Terrain glowing", "garryscape_glow_terrain");
            panel:CheckBox("Object glowing", "garryscape_glow_models");
            panel:CheckBox("Show model IDs", "garryscape_model_ids");
            panel:CheckBox("Custom water shader", "garryscape_water_shader");
            panel:CheckBox("Water fog", "garryscape_water_fog");
            local sky = panel:ComboBox("Skybox", "garryscape_skybox");
            sky:AddChoice("HD tan", "tan");
            sky:AddChoice("Black", "black");
            sky:AddChoice("Disabled", "disabled");
        end);
    end);
end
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
    ---@alias GarryscapeModelLabel {[1]: integer, [2]: number[]}
    ---@type {position: Vector, text: string}[]
    local labels = {};
    ---@type string[]
    local labelChunks = {};
    local receivedLabels = false;
    local function requestLabels()
        if receivedLabels or not modelLabels or not modelLabels:GetBool() then return; end
        net.Start("Garryscape.ModelLabels");
        net.SendToServer();
    end

    net.Receive("Garryscape.ModelLabels", function()
        local last = net.ReadBool();
        local labelOrigin = net.ReadVector() + Vector(0, 0, 8);
        local chunk = net.ReadData(net.ReadUInt(16));
        if not chunk then return; end
        labelChunks[#labelChunks + 1] = chunk;
        if not last then return; end
        local json = util.Decompress(table.concat(labelChunks));
        labelChunks = {};
        if not json then return; end
        local items = util.JSONToTable(json, true) --[[@as GarryscapeModelLabel[]?]];
        if not items then return; end
        for _, item in ipairs(items) do
            local pos = item[2];
            labels[#labels + 1] = {
                position = labelOrigin + Vector(pos[1], pos[2], pos[3]),
                text = tostring(item[1])
            };
        end
        receivedLabels = true;
    end);
    cvars.AddChangeCallback("garryscape_model_ids", requestLabels, "Garryscape.ModelLabels");
    hook.Add("InitPostEntity", "Garryscape.ModelLabels", requestLabels);

    ---@param pos Vector
    ---@param rotation Angle
    ---@param text string
    local function drawModelLabel(pos, rotation, text)
        cam.Start3D2D(pos, rotation, 0.24);
        draw.SimpleTextOutlined(text, "DermaDefaultBold", 0, 0, color_white,
            TEXT_ALIGN_CENTER, TEXT_ALIGN_BOTTOM, 1, color_black);
        cam.End3D2D();
    end

    hook.Add("PostDrawTranslucentRenderables", "Garryscape.ModelLabels", function(depth, sky)
        if depth or sky or not modelLabels or not modelLabels:GetBool() then return; end
        local eye = EyePos();
        local rotation = Angle(0, EyeAngles().y - 90, 90);
        if GetGlobalBool("GarryscapeModelPreview") then
            for _, ent in ipairs(ents.FindByName("garryscape_terrain_preview")) do
                local id = ent:GetNW2Int("GarryscapeModelId", -1);
                if id >= 0 then
                    local center = ent:OBBCenter();
                    local top = ent:LocalToWorld(Vector(center.x, center.y, ent:OBBMaxs().z + 8));
                    drawModelLabel(top, rotation, tostring(id));
                end
            end
            return;
        end
        if not GetGlobalBool("GarryscapeSceneryVisible") then return; end
        local direction = EyeAngles():Forward();
        local shown = 0;
        for _, label in ipairs(labels) do
            local delta = label.position - eye;
            if delta:LengthSqr() <= 640 * 640 and delta:Dot(direction) > 0 then
                drawModelLabel(label.position, rotation, label.text);
                shown = shown + 1;
                if shown >= 128 then break; end
            end
        end
    end);

    -- Non-solid scenery needs a cursor hit test, since world traces ignore it.
    ---@type Entity[]
    local nonSolidScenery = {};
    hook.Add("OnContextMenuOpen", "Garryscape.SceneryTargets", function()
        nonSolidScenery = {};
        for _, ent in ipairs(ents.GetAll()) do
            if ent:GetNW2Bool("GarryscapeScenery") and ent:GetSolid() == SOLID_NONE then
                nonSolidScenery[#nonSolidScenery + 1] = ent;
            end
        end
    end);
    hook.Add("OnContextMenuClose", "Garryscape.SceneryTargets", function()
        nonSolidScenery = {};
    end);

    local getHovered = properties.GetHovered;
    ---@diagnostic disable-next-line: name-style-check, duplicate-set-field
    properties.GetHovered = function(eyePos, direction)
        local ent, trace = getHovered(eyePos, direction);
        if #nonSolidScenery == 0 then return ent, trace; end
        ---@type Vector
        local ray = direction * 1024;
        local obstruction = trace or util.TraceLine({
            start = eyePos,
            endpos = eyePos + ray,
            filter = LocalPlayer():GetViewEntity()
        });
        local nearest = obstruction.Fraction;
        for _, candidate in ipairs(nonSolidScenery) do
            if IsValid(candidate) and candidate:GetPos():DistToSqr(eyePos) <= 2048 * 2048 then
                local _, _, fraction = util.IntersectRayWithOBB(eyePos, ray,
                    candidate:GetPos(), candidate:GetAngles(), candidate:OBBMins(), candidate:OBBMaxs());
                if fraction and fraction < nearest then
                    ent = candidate;
                    nearest = fraction;
                end
            end
        end
        return ent, trace;
    end;

    -- Keep the stock context-menu behavior for props and other entities.
    local openEntityMenu = properties.OpenEntityMenu;
    ---@diagnostic disable-next-line: name-style-check, duplicate-set-field
    properties.OpenEntityMenu = function(ent, trace)
        if isTerrain(ent) or (ent and IsValid(ent) and ent:GetNW2Bool("GarryscapeScenery")) then
            print("[Garryscape] Model: " .. (ent:GetModel() or "Unknown model"));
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
                if isTerrain(ent) and terrainGlow and not terrainGlow:GetBool() then return; end
                if ent and IsValid(ent) and ent:GetNW2Bool("GarryscapeScenery")
                    and sceneryGlow and not sceneryGlow:GetBool() then
                    return;
                end
            end
            showHover();
        end);
    end
end
