-- SPDX-License-Identifier: AGPL-3.0-or-later
if game.GetMap():lower() ~= "garryscape" then return; end
local spawnScenery = CreateConVar("garryscape_spawn_scenery", "1", 0, "Spawn scenery when loading Garryscape.", 0, 1);
local previewModel = CreateConVar("garryscape_preview_model", "", 0,
    "Preview one installed model by cache ID or full model path. Empty loads the region.");
---@type Entity?
local isolatedModel;
local origin = Vector(0, 0, -12000);
local position = Vector(0, 0, -10400);

local manifest = file.Read("data/garryscape/terrain_preview.json", "GAME");

---@class GarryscapeTerrainModel
---@field model string
---@field solid boolean
---@field surfaceProp? string
---@class GarryscapeSceneryPlacement
---@field model string
---@field position number[]
---@field yaw number
---@field slope? number[]
---@field collisionOnly? boolean
---@field passableToPlayers? boolean
---@field solid boolean
---@class GarryscapeLadder
---@field position number[]
---@field yaw number
---@field heights number[]
---@class GarryscapeBurnFace
---@field test fun(center: Vector, extent: Vector): boolean
---@field amount number
---@field interval number
---@class GarryscapeContact
---@field points number[][]
---@field effect {amount: number, interval: number, type: string}
---@class GarryscapeSceneryConfig
---@field contacts? GarryscapeContact[]
---@field placements GarryscapeSceneryPlacement[]
---@field ladders? GarryscapeLadder[]
---@field models? GarryscapeTerrainModel[]
---@class GarryscapePreviewNeighbor
---@field id string
---@field offset number[]
---@class GarryscapePreviewConfig
---@field models GarryscapeTerrainModel[]
---@field sourceBounds? number[][]
---@field waterVolumes? GarryscapeWaterVolume[]
---@field skipCollision? boolean
---@field terrainOnly? boolean
---@field regionSize? number
---@field previewModel? string
---@field scenery? GarryscapeSceneryConfig
---@field neighbors? GarryscapePreviewNeighbor[]
---@field world? {npcs: GarryscapePlaceholder[], items: GarryscapePlaceholder[]}
---@class GarryscapePlaceholder
---@field id integer
---@field position number[]

---@type GarryscapePreviewConfig?
local config = manifest and util.JSONToTable(manifest, true) --[[@as GarryscapePreviewConfig?]];
---@type ConVar?
local terrainDistance;
if config and config.regionSize then
    local distance = CreateConVar("garryscape_terrain_draw_distance", "5",
        bit.bor(FCVAR_ARCHIVE, FCVAR_REPLICATED), "Terrain draw radius in regions.", 0, 5);
    terrainDistance = distance;
    ---@diagnostic disable-next-line: name-style-check
    concommand.Add("garryscape_set_terrain_draw_distance", function(ply, _, args)
        if IsValid(ply) and not (ply:IsSuperAdmin() or ply:IsListenServerHost()) then return; end
        local radius = tonumber(args[1]);
        if radius and radius >= 0 and radius <= 5 then distance:SetInt(math.floor(radius)); end
    end);
end
---@type {config: GarryscapePreviewConfig, origin: Vector}[]
local regions = {};
---@type GarryscapeTerrainModel[]
local previewAssets = {};
if config then
    regions[1] = {config = config, origin = origin};
    for _, neighbor in ipairs(config.neighbors or {}) do
        local data = file.Read("data/garryscape/regions/" .. neighbor.id .. ".json", "GAME");
        local region = data and util.JSONToTable(data, true) --[[@as GarryscapePreviewConfig?]];
        if region then
            regions[#regions + 1] = {
                config = region,
                origin = Vector(neighbor.offset[1], neighbor.offset[2], origin.z)
            };
        else
            ErrorNoHalt("[Garryscape] Missing preview manifest for region " .. neighbor.id .. ".\n");
        end
    end
    local height, extent = nil, 0;
    for _, region in ipairs(regions) do
        local bounds = region.config.sourceBounds;
        if bounds and bounds[2] then
            local top = tonumber(bounds[2][3]);
            if top then height = math.max(height or top, top); end
        end
        extent = math.max(extent, math.abs(region.origin.x), math.abs(region.origin.y));
        for _, entry in ipairs(region.config.scenery and region.config.scenery.models or {}) do
            previewAssets[#previewAssets + 1] = entry;
        end
    end
    if config.terrainOnly and config.regionSize then
        position = Vector(0, 0, origin.z + (config.sourceBounds and config.sourceBounds[2][3] or 0) + 320);
    elseif height or extent > 0 then
        position = Vector(0, 0, math.min(16000, origin.z + (height or 0) + 1200 + extent * 2.75));
    end
end
local function validatePreviewModel()
    local selection = previewModel:GetString():Trim():lower();
    if selection == "" or selection == "region" then return; end
    for _, entry in ipairs(previewAssets) do
        if entry.model == selection or entry.model:match("/models/(%d+)/") == selection then return; end
    end
    ErrorNoHalt("[Garryscape] Model is unavailable in this addon: " .. selection .. "\n");
    previewModel:Revert();
end
cvars.AddChangeCallback("garryscape_preview_model", validatePreviewModel, "Garryscape.PreviewModel");
validatePreviewModel();

util.AddNetworkString("Garryscape.ModelLabels");
---@type table<Player, number>
local labelRequests = setmetatable({}, {__mode = "k"});
---@type string?
local compressedLabels;
net.Receive("Garryscape.ModelLabels", function(messageBits, ply)
    if messageBits ~= 0 then return; end
    local now = CurTime();
    if now < (labelRequests[ply] or 0) then return; end
    labelRequests[ply] = now + 2;
    if not compressedLabels then
        local labels = file.Read("data/garryscape/model_labels.json", "GAME") or "[]";
        compressedLabels = util.Compress(labels);
    end
    if not compressedLabels then return; end
    local size = #compressedLabels;
    for offset = 1, size, 60000 do
        local last = math.min(offset + 59999, size);
        local chunk = compressedLabels:sub(offset, last);
        net.Start("Garryscape.ModelLabels");
        net.WriteBool(last == size);
        net.WriteVector(origin);
        net.WriteUInt(#chunk, 16);
        net.WriteData(chunk, #chunk);
        net.Send(ply);
    end
end);

hook.Add("PlayerSpawn", "Garryscape.TerrainPreview", function(ply)
    timer.Simple(0, function()
        if not IsValid(ply) then return; end
        ply:SetMoveType(MOVETYPE_NOCLIP);
        local model = isolatedModel;
        if IsValid(model) then
            ---@cast model Entity
            local center = model:LocalToWorld(model:OBBCenter());
            local distance = math.max(96, (model:OBBMaxs() - model:OBBMins()):Length() * 1.25);
            local eye = center + Vector(1, -1, 0.6):GetNormalized() * distance;
            ply:SetPos(eye - ply:GetViewOffset());
            ply:SetEyeAngles((center - eye):Angle());
        else
            ply:SetPos(position);
            ply:SetEyeAngles(Angle(89, 0, 0));
        end
    end);
end);

---@class GarryscapeWaterVolume
---@field surface number[][]
---@field bottom number
---@field liquid? string

---@class GarryscapeWaterleveler
---@field SpawnHullGroup? fun(ply: Player?, hulls: Vector[][], options: {liquid: string}): number?, string?
---@field RemoveBox fun(id: number)
---@type GarryscapeWaterleveler?
local waterApi;
---@type number[]
local waterIds = {};

local function removeWater()
    if waterApi then
        for _, id in ipairs(waterIds) do waterApi.RemoveBox(id); end
    end
    waterIds = {};
end

---@param volumes GarryscapeWaterVolume[]
---@param regionOrigin Vector
local function spawnWater(volumes, regionOrigin)
    waterApi = rawget(_G, "WLWater") --[[@as GarryscapeWaterleveler?]];
    if not waterApi or not waterApi.SpawnHullGroup then
        ErrorNoHalt("[Garryscape] Waterleveler hull groups are unavailable; terrain water has no volume.\n");
        return;
    end

    -- The cache mesh supplies the visible surface. Waterleveler accepts up to 32 hulls per group.
    local index = 1;
    while index <= #volumes do
        ---@type Vector[][]
        local hulls = {};
        local level = volumes[index].surface[1][3];
        local liquid = volumes[index].liquid or "water";
        while index <= #volumes and #hulls < 32 and volumes[index].surface[1][3] == level
            and (volumes[index].liquid or "water") == liquid do
            local volume = volumes[index];
            ---@type Vector[]
            local hull = {};
            for _, vertex in ipairs(volume.surface) do
                local east, north = regionOrigin.x + vertex[1], regionOrigin.y + vertex[2];
                hull[#hull + 1] = Vector(east, north, regionOrigin.z + vertex[3]);
                hull[#hull + 1] = Vector(east, north, regionOrigin.z + volume.bottom);
            end
            hulls[#hulls + 1] = hull;
            index = index + 1;
        end
        local id, err = waterApi.SpawnHullGroup(nil, hulls, {liquid = liquid});
        if not id then
            removeWater();
            ErrorNoHalt("[Garryscape] Waterleveler failed: " .. tostring(err) .. "\n");
            return;
        end
        waterIds[#waterIds + 1] = id;
    end
end

---@param assets GarryscapeTerrainModel[]
---@param selection string
local function spawnSingleModel(assets, selection)
    for _, entry in ipairs(assets) do
        local path = entry.model;
        if path == selection or path:match("/models/(%d+)/") == selection then
            if not util.IsValidModel(path) then break; end
            local ent = ents.Create("prop_dynamic_override");
            if not IsValid(ent) then break; end
            ent:SetName("garryscape_terrain_preview");
            ent:SetModel(path);
            ent:SetPos(origin);
            ent:SetNW2Bool("GarryscapeScenery", true);
            ent:SetNW2Int("GarryscapeModelId", tonumber(path:match("/models/(%d+)/")) or -1);
            ent:SetNW2String("GarryscapeSurfaceProp", entry.surfaceProp or "none");
            ent:SetKeyValue("solid", entry.solid and "6" or "0");
            ent:SetKeyValue("DefaultAnim", "idle");
            ent:Spawn();
            ent:DrawShadow(false);
            isolatedModel = ent;
            return;
        end
    end
    ErrorNoHalt("[Garryscape] Model is unavailable in this addon: " .. selection .. "\n");
end

local playerHullMins, playerHullMaxs = Vector(-16, -16, 0), Vector(16, 16, 72);

---@param from Vector
---@param to Vector
---@return TraceResult
local function tracePlayerHull(from, to)
    return util.TraceHull({
        start = from,
        endpos = to,
        mins = playerHullMins,
        maxs = playerHullMaxs,
        mask = MASK_PLAYERSOLID,
        collisiongroup = COLLISION_GROUP_PLAYER_MOVEMENT,
    });
end

---@param center Vector
---@param outward Vector
---@param heights number[]
local function spawnLadder(center, outward, heights)
    outward.z = 0;
    outward:Normalize();
    local base = center + Vector(0, 0, heights[1]);
    local top = center + Vector(0, 0, heights[2]);
    local offset = outward * 22;
    local clearance = -1;
    local step = Vector(0, 0, 2);
    -- A ladder beside a floor opening can need a smaller offset than one against a wall.
    for _, units in ipairs({22, -22, 16, -16, 12, -12, 9, -9, 6, -6, 5.25, -5.25}) do
        local candidate = outward * units;
        local sweep = tracePlayerHull(base + candidate + step, top + candidate + step);
        if not sweep.StartSolid and sweep.Fraction > clearance then
            offset = candidate;
            clearance = sweep.Fraction;
            if clearance == 1 then break; end
        end
    end
    base = base + offset + step;
    top = top + offset + step;
    local ladder = ents.Create("func_useableladder");
    if not IsValid(ladder) then return; end
    ladder:SetName("garryscape_terrain_preview");
    ladder:SetPos(base);
    ladder:SetKeyValue("point0", string.format("%f %f %f", top.x, top.y, top.z));
    ladder:SetKeyValue("point1", string.format("%f %f %f", base.x, base.y, base.z));
    ladder:Spawn();
    local sideways = Vector(-outward.y, outward.x, 0) * 30;
    local ahead = (offset:Dot(outward) < 0 and -outward or outward) * 32;
    for _, point in ipairs({base, top}) do
        for _, shift in ipairs({ahead, -ahead, sideways, -sideways}) do
            local candidate = point + shift;
            local ground = tracePlayerHull(candidate + Vector(0, 0, 18), candidate - Vector(0, 0, 24));
            if ground.Hit and not ground.StartSolid and ground.HitNormal.z >= 0.7 then
                local exit = ents.Create("info_ladder_dismount");
                if IsValid(exit) then
                    exit:SetName("garryscape_terrain_preview");
                    exit:SetPos(ground.HitPos + Vector(0, 0, 1));
                    exit:Spawn();
                end
            end
        end
    end
    ladder:Activate();
end

---@param region GarryscapePreviewConfig
---@param regionOrigin Vector
---@return Entity[]
local function spawnRegionTerrain(region, regionOrigin)
    ---@type Entity[]
    local terrain = {};
    for _, entry in ipairs(region.models) do
        local model = entry.model;
        if util.IsValidModel(model) then
            local ent = ents.Create("prop_dynamic_override");
            if IsValid(ent) then
                ent:SetName("garryscape_terrain_preview");
                ent:SetModel(model);
                ent:SetPos(regionOrigin);
                ent:SetNW2Bool("GarryscapeTerrain", true);
                ent:SetKeyValue("solid", entry.solid and "6" or "0");
                ent:Spawn();
                ent:DrawShadow(false);
                terrain[#terrain + 1] = ent;
            end
        else
            ErrorNoHalt("[Garryscape] Missing compiled terrain model: " .. model .. "\n");
        end
    end
    return terrain;
end

---@param model string
---@param kind string
---@param entry GarryscapePlaceholder
---@param regionOrigin Vector
local function spawnPlaceholder(model, kind, entry, regionOrigin)
    local ent = ents.Create("prop_dynamic_override");
    if not IsValid(ent) then return; end
    local point = entry.position;
    ent:SetName("garryscape_terrain_preview");
    ent:SetModel(model);
    ent:SetPos(regionOrigin + Vector(point[1], point[2], point[3] + 1));
    ent:SetNW2Bool("GarryscapeScenery", true);
    ent:SetNW2String("GarryscapePlaceholder", kind);
    ent:SetNW2Int("GarryscapePlaceholderId", entry.id);
    ent:SetKeyValue("solid", "0");
    ent:Spawn();
    ent:DrawShadow(false);
end

---@param region GarryscapePreviewConfig
---@param regionOrigin Vector
---@param ladders {position: Vector, outward: Vector, heights: number[]}[]
local function spawnRegion(region, regionOrigin, ladders)
    spawnRegionTerrain(region, regionOrigin);
    if not region.skipCollision and region.waterVolumes and #region.waterVolumes > 0 then
        spawnWater(region.waterVolumes, regionOrigin);
    end
    if not spawnScenery:GetBool() then return; end
    if region.world then
        for _, npc in ipairs(region.world.npcs) do
            spawnPlaceholder("models/mossman.mdl", "npc", npc, regionOrigin);
        end
        for _, item in ipairs(region.world.items) do
            spawnPlaceholder("models/hunter/blocks/cube05x05x05.mdl", "item", item, regionOrigin);
        end
    end
    if region.scenery then
        for _, entry in ipairs(region.scenery.placements) do
            if util.IsValidModel(entry.model) then
                local ent = ents.Create("prop_dynamic_override");
                if IsValid(ent) then
                    local pos = entry.position;
                    ent:SetName("garryscape_terrain_preview");
                    ent:SetModel(entry.model);
                    ent:SetPos(Vector(regionOrigin.x + pos[1], regionOrigin.y + pos[2], regionOrigin.z + pos[3]));
                    local slope = entry.slope or {0, 0};
                    ent:SetAngles(Angle(slope[1], entry.yaw, slope[2]));
                    ent:SetNW2Bool("GarryscapeScenery", true);
                    ent:SetKeyValue("solid", entry.solid and "6" or "0");
                    ent:SetKeyValue("DefaultAnim", "idle");
                    ent:Spawn();
                    ent:DrawShadow(false);
                    if entry.passableToPlayers then ent:SetCollisionGroup(COLLISION_GROUP_PASSABLE_DOOR); end
                    if entry.collisionOnly then ent:SetRenderMode(RENDERMODE_NONE); end
                end
            else
                ErrorNoHalt("[Garryscape] Missing compiled scenery model: " .. entry.model .. "\n");
            end
        end
        for _, entry in ipairs(region.scenery.ladders or {}) do
            local pos = entry.position;
            ladders[#ladders + 1] = {
                position = Vector(regionOrigin.x + pos[1], regionOrigin.y + pos[2], regionOrigin.z + pos[3]),
                outward = Angle(0, entry.yaw, 0):Forward(), heights = entry.heights
            };
        end
    end
end

local streamTimer = "Garryscape.StreamTerrain";
-- Inside faces of the world brushes in mapsrc/garryscape.vmf.
local mapHalfWidth, mapBottom, mapTop = 16352, -16352, 16352;

---@param regionSize number
---@param skipCollision boolean?
---@param distance ConVar
local function startTerrainStreaming(regionSize, skipCollision, distance)
    local half = regionSize / 2;
    local maxRadius = math.ceil((mapHalfWidth - half) / regionSize) - 1;
    local function streamRadius()
        return math.min(distance:GetInt(), maxRadius);
    end
    local function tileIndex(coordinate)
        return math.floor((coordinate + half) / regionSize);
    end
    local function key(x, y)
        return x .. "," .. y;
    end
    ---@type table<string, GarryscapePreviewConfig>
    local available = {};
    for _, region in ipairs(regions) do
        available[key(tileIndex(region.origin.x), tileIndex(region.origin.y))] = region.config;
    end
    ---@type table<string, Entity[]>
    local active = {};
    local centerX, centerY, oldRadius = 0, 0, -1;

    ---@param regionOrigin Vector
    ---@return Entity[]
    local function spawnEmptyRegionBlocker(regionOrigin)
        if skipCollision then return {}; end
        local blocker = ents.Create("base_anim");
        if not IsValid(blocker) then return {}; end
        blocker:SetName("garryscape_terrain_preview");
        blocker:SetPos(Vector(regionOrigin.x, regionOrigin.y, 0));
        blocker:SetModel("models/hunter/blocks/cube05x05x05.mdl");
        blocker:SetNW2Bool("GarryscapeTerrain", true);
        blocker:SetNW2Bool("GarryscapeEmptyRegion", true);
        blocker:Spawn();
        blocker:SetRenderMode(RENDERMODE_NONE);
        blocker:PhysicsInitBox(Vector(-half, -half, mapBottom), Vector(half, half, mapTop));
        blocker:SetSolid(SOLID_VPHYSICS);
        blocker:EnableCustomCollisions();
        local phys = blocker:GetPhysicsObject();
        if IsValid(phys) then phys:EnableMotion(false); end
        return {blocker};
    end
    local function moveTerrain(entities, regionOrigin)
        for _, ent in ipairs(entities) do
            if IsValid(ent) then
                local location = Vector(regionOrigin.x, regionOrigin.y, ent:GetPos().z);
                ent:SetPos(location);
                local phys = ent:GetPhysicsObject();
                if IsValid(phys) then phys:SetPos(location); end
            end
        end
    end

    local function update(x, y, radius)
        local moved = x ~= centerX or y ~= centerY;
        ---@type table<string, Entity[]>
        local nextActive = {};
        for sourceX = x - radius, x + radius do
            for sourceY = y - radius, y + radius do
                local id = key(sourceX, sourceY);
                local regionOrigin = origin + Vector((sourceX - x) * regionSize, (sourceY - y) * regionSize, 0);
                local entities = active[id];
                if entities then
                    nextActive[id] = entities;
                    if moved then moveTerrain(entities, regionOrigin); end
                else
                    local region = available[id];
                    nextActive[id] = region and #region.models > 0 and spawnRegionTerrain(region, regionOrigin)
                        or spawnEmptyRegionBlocker(regionOrigin);
                end
            end
        end
        for id, entities in pairs(active) do
            if not nextActive[id] then
                for _, ent in ipairs(entities) do
                    if IsValid(ent) then ent:Remove(); end
                end
            end
        end
        if moved then
            local shift = Vector((centerX - x) * regionSize, (centerY - y) * regionSize, 0);
            for _, ply in ipairs(player.GetAll()) do
                if ply:Alive() then
                    ply:SetGroundEntity(NULL);
                    ply:SetPos(ply:GetPos() + shift);
                end
            end
        end
        centerX, centerY, oldRadius = x, y, radius;
        active = nextActive;
        SetGlobalVector("GarryscapeTerrainOffset", Vector(-x * regionSize, -y * regionSize, 0));
        SetGlobalInt("GarryscapeTerrainRadius", radius);
    end

    local function terrainGround(x, y)
        local trace = util.TraceHull({
            start = Vector(x, y, origin.z + 2048),
            endpos = Vector(x, y, origin.z - 1400),
            mins = playerHullMins,
            maxs = playerHullMaxs,
            mask = MASK_PLAYERSOLID,
            ignoreworld = true,
            filter = function(ent)
                return ent:GetNW2Bool("GarryscapeTerrain") and not ent:GetNW2Bool("GarryscapeEmptyRegion");
            end
        });
        if trace.Hit and not trace.StartSolid then return trace.HitPos; end
    end

    ---@param ply Player
    local function rescue(ply)
        local current = ply:GetPos();
        if current.z > origin.z - 1400 then return; end
        local ground = terrainGround(current.x, current.y) or terrainGround(0, 0) or origin;
        ply:SetPos(ground + Vector(0, 0, 2));
        ply:SetLocalVelocity(vector_origin);
    end

    update(0, 0, streamRadius());
    timer.Create(streamTimer, 0.1, 0, function()
        local lead = player.GetHumans()[1];
        local x, y, radius = centerX, centerY, streamRadius();
        if IsValid(lead) and lead:Alive() then
            local current = lead:GetPos();
            x, y = x + tileIndex(current.x), y + tileIndex(current.y);
        end
        if x ~= centerX or y ~= centerY or radius ~= oldRadius then update(x, y, radius); end
        for _, ply in ipairs(player.GetAll()) do
            if ply:Alive() then rescue(ply); end
        end
    end);
end

-- Use the separating axes of a triangle and a player hull. Project the
-- static face only once. This never constructs a runtime physics object.
---@param face GarryscapeContact
---@param regionOrigin Vector
---@return fun(center: Vector, extent: Vector): boolean
local function contactTest(face, regionOrigin)
    ---@param i integer
    ---@return Vector
    local function point(i)
        local p = face.points[i];
        return regionOrigin + Vector(p[1], p[2], p[3]);
    end
    local a, b, c = point(1), point(2), point(3);
    ---@type {axis: Vector, low: number, high: number}[]
    local planes = {};
    ---@param axis Vector
    local function project(axis)
        if axis:LengthSqr() == 0 then return; end
        local x, y, z = axis:Dot(a), axis:Dot(b), axis:Dot(c);
        planes[#planes + 1] = {axis = axis, low = math.min(x, y, z), high = math.max(x, y, z)};
    end
    for _, axis in ipairs({Vector(1, 0, 0), Vector(0, 1, 0), Vector(0, 0, 1)}) do
        project(axis);
        project(axis:Cross(b - a));
        project(axis:Cross(c - b));
        project(axis:Cross(a - c));
    end
    project((b - a):Cross(c - a));
    ---@param center Vector
    ---@param extent Vector
    ---@return boolean
    local function intersects(center, extent)
        for _, plane in ipairs(planes) do
            local axis = plane.axis;
            local distance = axis:Dot(center);
            local radius = math.abs(axis.x) * extent.x + math.abs(axis.y) * extent.y + math.abs(axis.z) * extent.z;
            if distance + radius < plane.low or distance - radius > plane.high then return false; end
        end
        return true;
    end
    return intersects;
end

local contactTimer = "Garryscape.ContactDamage";
local function startContacts()
    ---@type GarryscapeBurnFace[]
    local contacts = {};
    for _, region in ipairs(regions) do
        local scene = region.config.scenery;
        for _, face in ipairs(scene and scene.contacts or {}) do
            contacts[#contacts + 1] = {
                test = contactTest(face, region.origin), amount = face.effect.amount, interval = face.effect.interval
            };
        end
    end
    if #contacts == 0 then return; end
    ---@type table<Player, number>
    local cooldown = setmetatable({}, {__mode = "k"});
    timer.Create(contactTimer, 0.1, 0, function()
        local now = CurTime();
        for _, ply in ipairs(player.GetAll()) do
            if ply:Alive() and (cooldown[ply] or 0) <= now then
                local low, high = ply:WorldSpaceAABB();
                local center, extent = (low + high) * 0.5, (high - low) * 0.5;
                for _, contact in ipairs(contacts) do
                    if contact.test(center, extent) then
                        cooldown[ply] = now + contact.interval;
                        local damage = DamageInfo();
                        damage:SetDamageType(DMG_BURN);
                        damage:SetDamage(contact.amount);
                        damage:SetAttacker(game.GetWorld());
                        damage:SetInflictor(game.GetWorld());
                        ply:TakeDamageInfo(damage);
                        break;
                    end
                end
            end
        end
    end);
end

local function spawnTerrain()
    timer.Remove(contactTimer);
    if config and config.terrainOnly and config.regionSize then timer.Remove(streamTimer); end
    isolatedModel = nil;
    removeWater();
    for _, ent in ipairs(ents.FindByName("garryscape_terrain_preview")) do
        ent:Remove();
    end
    if not config or not config.models then
        ErrorNoHalt("[Garryscape] Missing terrain preview manifest; convert the region again.\n");
        return;
    end
    local selection = previewModel:GetString():Trim():lower();
    if selection == "" then selection = config.previewModel or ""; end
    local previewing = selection ~= "" and selection ~= "region";
    SetGlobalBool("GarryscapeModelPreview", previewing);
    SetGlobalBool("GarryscapeSceneryVisible", not previewing and spawnScenery:GetBool());
    if previewing then
        spawnSingleModel(previewAssets, selection);
        return;
    end
    local regionSize = config.regionSize;
    if regionSize then
        SetGlobalFloat("GarryscapeStaticRegionSize", config.terrainOnly and 0 or regionSize);
    end
    if config.terrainOnly and regionSize and terrainDistance then
        startTerrainStreaming(regionSize, config.skipCollision, terrainDistance);
        return;
    end
    ---@type {position: Vector, outward: Vector, heights: number[]}[]
    local ladders = {};
    for _, region in ipairs(regions) do
        spawnRegion(region.config, region.origin, ladders);
    end
    if spawnScenery:GetBool() then startContacts(); end
    for _, ladder in ipairs(ladders) do
        spawnLadder(ladder.position, ladder.outward, ladder.heights);
    end
end

hook.Add("InitPostEntity", "Garryscape.TerrainPreview", spawnTerrain);
hook.Add("PostCleanupMap", "Garryscape.TerrainPreview", function()
    -- Waterleveler clears its volumes during PostCleanupMap.
    timer.Simple(0, spawnTerrain);
end);
