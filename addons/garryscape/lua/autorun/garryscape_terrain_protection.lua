-- SPDX-License-Identifier: AGPL-3.0-or-later
local previewMap = game.GetMap():lower() == "garryscape";

---@param ent Entity?
---@return boolean
local function isTerrain(ent)
    return ent ~= nil and IsValid(ent) and ent:GetNW2Bool("GarryscapeTerrain");
end

---@param ply Player
---@param ent Entity
---@return boolean?
local function denyTerrainInteraction(ply, ent)
    if IsValid(ply) and isTerrain(ent) then return false; end
end

if previewMap then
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
end

if CLIENT then
    local labelDistanceMinimum, labelDistanceMaximum = 64, 4096;
    local sceneryDistanceMaximum = 32768;
    local surfaceOptions = {"all", "none", "concrete", "dirt", "glass", "grass", "gravel",
        "sand", "slime", "snow", "solidmetal", "tile", "water", "wood"};
    local terrainGlow = CreateClientConVar("garryscape_glow_terrain", "0", true, false, "", 0, 1);
    local sceneryGlow = CreateClientConVar("garryscape_glow_models", "0", true, false, "", 0, 1);
    local sceneryDrawDistance = CreateClientConVar("garryscape_scenery_draw_distance", "2000", true, false,
        "Maximum scenery draw distance in Source units. Zero is unlimited.", 0, sceneryDistanceMaximum);
    local modelLabels = CreateClientConVar("garryscape_model_ids", "0", true, false, "", 0, 1);
    local modelLabelDistance = CreateClientConVar("garryscape_model_id_distance", "100", true, false, "",
        labelDistanceMinimum, labelDistanceMaximum);
    local modelLabelSurface = CreateClientConVar("garryscape_model_id_surface", "all", true, false);
    local function validateSurface()
        if not table.HasValue(surfaceOptions, modelLabelSurface:GetString()) then
            modelLabelSurface:Revert();
        end
    end
    cvars.AddChangeCallback("garryscape_model_id_surface", validateSurface, "Garryscape.ModelLabelSurface");
    validateSurface();
    hook.Add("AddToolMenuCategories", "Garryscape.Settings", function()
        spawnmenu.AddToolCategory("Utilities", "Garryscape", "Garryscape");
    end);
    ---@class GarryscapeTerrainRadiusSlider : DNumSlider
    ---@field OnValueChanged fun(slider: GarryscapeTerrainRadiusSlider, value: number)

    hook.Add("PopulateToolMenu", "Garryscape.Settings", function()
        ---@diagnostic disable-next-line: deprecated
        spawnmenu.AddToolMenuOption("Utilities", "Garryscape", "GarryscapeSettings", "Settings", "", "", function(panel)
            local sky = panel:ComboBox("Skybox", "garryscape_skybox");
            sky:SetSortItems(false);
            sky:AddChoice("HD tan", "tan");
            sky:AddChoice("Black", "black");
            sky:AddChoice("Disabled", "disabled");

            panel:CheckBox("Terrain glowing", "garryscape_glow_terrain");
            local objectGlow = panel:CheckBox("Object glowing", "garryscape_glow_models");
            objectGlow:GetParent():DockPadding(10, 2, 10, 0);
            panel:NumSlider("Scenery draw distance (0 = unlimited)", "garryscape_scenery_draw_distance",
                0, sceneryDistanceMaximum, 0);
            local terrainDistance = GetConVar("garryscape_terrain_draw_distance");
            -- The slider sends a command instead of binding a client ConVar.
            ---@diagnostic disable-next-line: param-type-mismatch
            local radius = panel:NumSlider("Terrain draw distance (regions)", nil, 0, 5, 0);
            ---@cast radius GarryscapeTerrainRadiusSlider
            radius:SetDefaultValue(5);
            radius:SetValue(terrainDistance and terrainDistance:GetInt() or 5);
            radius:SetEnabled(terrainDistance ~= nil);
            ---@diagnostic disable-next-line: name-style-check
            radius.OnValueChanged = function(_, value)
                local rounded = math.Round(value);
                if terrainDistance and rounded ~= terrainDistance:GetInt() then
                    RunConsoleCommand("garryscape_set_terrain_draw_distance", tostring(rounded));
                end
            end;
            panel:CheckBox("Show model IDs", "garryscape_model_ids");
            panel:NumSlider("Model ID draw distance", "garryscape_model_id_distance",
                labelDistanceMinimum, labelDistanceMaximum, 0);
            local surfaces = panel:ComboBox("Model ID surface property", "garryscape_model_id_surface");
            surfaces:GetParent():DockPadding(10, 2, 10, 0);
            local selected = modelLabelSurface:GetString();
            for _, name in ipairs(surfaceOptions) do
                local label = name == "all" and "All" or (name == "none" and "None" or name);
                surfaces:AddChoice(label, name, selected == name);
            end
            panel:CheckBox("Custom water shader", "garryscape_water_shader");
            local waterFog = panel:CheckBox("Water fog", "garryscape_water_fog");
            waterFog:GetParent():DockPadding(10, 2, 10, 0);
            panel:NumSlider("Ambient volume", "garryscape_ambient_volume", 0, 1, 2);
            panel:NumSlider("Music volume", "garryscape_music_volume", 0, 1, 2);
        end);
    end);
    if not previewMap then return; end
    ---@alias GarryscapeRenderOverride fun(ent: Entity, flags: number)
    ---@class GarryscapeSceneryEntity : Entity
    ---@field RenderOverride? GarryscapeRenderOverride

    ---@type table<Entity, {renderOverride: GarryscapeRenderOverride?}>
    local hiddenScenery = {};
    local distanceTimer = "Garryscape.SceneryDrawDistance";

    ---@type GarryscapeRenderOverride
    local function suppressSceneryDraw() end

    ---@param ent GarryscapeSceneryEntity
    local function restoreSceneryEntity(ent)
        local state = hiddenScenery[ent];
        if not state then return; end
        if IsValid(ent) then
            if ent.RenderOverride == suppressSceneryDraw then
                ---@diagnostic disable-next-line: name-style-check
                ent.RenderOverride = state.renderOverride;
            end
            ent:SetNoDraw(false);
        end
        hiddenScenery[ent] = nil;
    end

    local function restoreScenery()
        for ent in pairs(hiddenScenery) do
            ---@cast ent GarryscapeSceneryEntity
            restoreSceneryEntity(ent);
        end
    end

    ---@param ent Entity
    ---@param eye Vector
    ---@param cutoff number
    ---@return boolean
    local function sceneryOutOfRange(ent, eye, cutoff)
        -- Batched models can be offset well away from their region origin.
        local mins, maxs = ent:GetRenderBounds();
        local view = ent:WorldToLocal(eye);
        local dx = view.x - math.Clamp(view.x, mins.x, maxs.x);
        local dy = view.y - math.Clamp(view.y, mins.y, maxs.y);
        local dz = view.z - math.Clamp(view.z, mins.z, maxs.z);
        return dx * dx + dy * dy + dz * dz > cutoff;
    end

    local function updateVisibility()
        if not IsValid(LocalPlayer()) then return; end
        if GetGlobalBool("GarryscapeModelPreview") then
            restoreScenery();
            return;
        end
        local range = sceneryDrawDistance:GetFloat();
        local rangeSquared = range * range;
        local restoreRange = range - math.min(32, range * 0.05);
        local restoreRangeSquared = restoreRange * restoreRange;
        local eye = MainEyePos();
        local regionSize = GetGlobalFloat("GarryscapeStaticRegionSize", 0);
        local terrainRadius = GetConVar("garryscape_terrain_draw_distance");
        local radius = terrainRadius and terrainRadius:GetInt() or 5;
        local viewRegion = vector_origin;
        if regionSize > 0 then
            viewRegion = Vector(
                math.floor(eye.x / regionSize + 0.5), math.floor(eye.y / regionSize + 0.5), 0);
        end
        -- The GLua library does not type the iterator callback's returns.
        ---@diagnostic disable-next-line: no-unknown
        for _, ent in ents.Iterator() do
            local scenery = range > 0 and ent:GetNW2Bool("GarryscapeScenery");
            local terrain = regionSize > 0 and ent:GetNW2Bool("GarryscapeTerrain");
            local state = hiddenScenery[ent];
            if state or ((scenery or terrain) and not ent:IsDormant() and ent:GetRenderMode() ~= RENDERMODE_NONE) then
                ---@cast ent GarryscapeSceneryEntity
                local cutoff = state and restoreRangeSquared or rangeSquared;
                local hide = scenery and sceneryOutOfRange(ent, eye, cutoff);
                if terrain then
                    local region = ent:GetPos();
                    hide = math.abs(math.Round(region.x / regionSize) - viewRegion.x) > radius
                        or math.abs(math.Round(region.y / regionSize) - viewRegion.y) > radius;
                end
                if hide then
                    if not state and not ent:GetNoDraw() then
                        state = {renderOverride = ent.RenderOverride};
                        hiddenScenery[ent] = state;
                        -- Networked effects can clear NoDraw between distance checks.
                        ---@diagnostic disable-next-line: name-style-check
                        ent.RenderOverride = suppressSceneryDraw;
                    end
                    if state and not ent:GetNoDraw() then ent:SetNoDraw(true); end
                elseif state then
                    restoreSceneryEntity(ent);
                end
            end
        end
    end

    cvars.AddChangeCallback("garryscape_scenery_draw_distance", updateVisibility, distanceTimer);
    cvars.AddChangeCallback("garryscape_terrain_draw_distance", updateVisibility, distanceTimer);
    hook.Add("EntityRemoved", distanceTimer, function(ent) hiddenScenery[ent] = nil; end);
    timer.Create(distanceTimer, 0.1, 0, updateVisibility);

    ---@alias GarryscapeModelLabel {[1]: integer, [2]: number[], [3]: string[]?}
    ---@type {position: Vector, texts: table<string, string>}[]
    local labels = {};
    ---@type string[]
    local labelChunks = {};
    local receivedLabels = false;
    local function requestLabels()
        if receivedLabels or not modelLabels:GetBool() then return; end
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
        ---@type table<string, {position: Vector, texts: table<string, string>}>
        local groups = {};
        for _, item in ipairs(items) do
            local pos = item[2];
            local key = string.format("%.6f,%.6f,%.6f", pos[1], pos[2], pos[3]);
            local group = groups[key];
            if not group then
                group = {position = labelOrigin + Vector(pos[1], pos[2], pos[3]), texts = {}};
                groups[key] = group;
                labels[#labels + 1] = group;
            end
            local surfaces = item[3] or {"none"};
            surfaces[#surfaces + 1] = "all";
            for _, soil in ipairs(surfaces) do
                local previous = group.texts[soil];
                group.texts[soil] = previous and previous .. ", " .. item[1] or tostring(item[1]);
            end
        end
        receivedLabels = true;
    end);
    cvars.AddChangeCallback("garryscape_model_ids", requestLabels, "Garryscape.ModelLabels");
    hook.Add("InitPostEntity", "Garryscape.ModelLabels", requestLabels);

    ---@param pos Vector
    ---@param text string
    local function drawModelLabel(pos, text)
        local point = pos:ToScreen();
        if point.visible and point.x >= 0 and point.x <= ScrW() and point.y >= 0 and point.y <= ScrH() then
            draw.SimpleTextOutlined(text, "DermaDefaultBold", math.Round(point.x), math.Round(point.y), color_white,
                TEXT_ALIGN_CENTER, TEXT_ALIGN_BOTTOM, 1, color_black);
        end
    end

    hook.Add("HUDPaint", "Garryscape.ModelLabels", function()
        if not modelLabels:GetBool() then return; end
        local eye = EyePos();
        local direction = EyeAngles():Forward();
        local distance = modelLabelDistance:GetInt();
        local maxDistance = distance * distance;
        local filter = modelLabelSurface:GetString();
        render.PushFilterMag(TEXFILTER.POINT);
        render.PushFilterMin(TEXFILTER.POINT);
        if GetGlobalBool("GarryscapeModelPreview") then
            for _, ent in ipairs(ents.FindByName("garryscape_terrain_preview")) do
                local id = ent:GetNW2Int("GarryscapeModelId", -1);
                if id >= 0 and (filter == "all" or filter == ent:GetNW2String("GarryscapeSurfaceProp", "none")) then
                    local center = ent:OBBCenter();
                    local top = ent:LocalToWorld(Vector(center.x, center.y, ent:OBBMaxs().z + 8));
                    if top:DistToSqr(eye) <= maxDistance then drawModelLabel(top, tostring(id)); end
                end
            end
        elseif GetGlobalBool("GarryscapeSceneryVisible") then
            for _, label in ipairs(labels) do
                local text = label.texts[filter];
                local delta = label.position - eye;
                if text and delta:LengthSqr() <= maxDistance and delta:Dot(direction) > 0 then
                    drawModelLabel(label.position, text);
                end
            end
        end
        render.PopFilterMin();
        render.PopFilterMag();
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
                if isTerrain(ent) and not terrainGlow:GetBool() then return; end
                if ent and IsValid(ent) and ent:GetNW2Bool("GarryscapeScenery")
                    and (hiddenScenery[ent] or not sceneryGlow:GetBool()) then
                    return;
                end
            end
            showHover();
        end);
    end
end
