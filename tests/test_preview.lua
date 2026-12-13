-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Exercise teleport hooks without pretending to run the Source engine.
-- The test injects dynamic engine mocks under their original API names.
---@diagnostic disable: no-unknown
local script = "addons/garryscape/lua/autorun/server/garryscape_preview.lua";
net = {Receive = function() end};
local hooks, timers, map, config, entities, errors, validModel;
local neighborConfigs;
local activeTerrainRadius;
local previewSelection = "";
local onPreviewChange = function() end;
cvars = {
    AddChangeCallback = function(name, callback)
        assert(name == "garryscape_preview_model");
        onPreviewChange = callback;
    end
};
---@param x number
---@param y number
---@param z number
---@return Vector
---@diagnostic disable-next-line: name-style-check
function Vector(x, y, z)
    return setmetatable({
        x, y, z,
        x = x,
        y = y,
        z = z
    }, {
        __add = function(left, right)
            return Vector(left.x + right.x, left.y + right.y, left.z + right.z);
        end
    }) --[[@as Vector]];
end

---@param p number
---@param y number
---@param r number
---@return Angle
---@diagnostic disable-next-line: name-style-check
function Angle(p, y, r)
    return {
        p, y, r,
        p = p,
        y = y,
        r = r,
        pitch = p,
        yaw = y,
        roll = r,
        x = p,
        z = r
    } --[[@as Angle]];
end

---@param value any
---@return boolean
function isstring(value)
    return type(value) == "string";
end

---@param value string
---@diagnostic disable-next-line: name-style-check
function ErrorNoHalt(value)
    errors[#errors + 1] = value;
end

---@param value any
---@return boolean
function istable(value)
    return type(value) == "table";
end

---@param value any
---@return boolean
---@diagnostic disable-next-line: name-style-check
function IsValid(value)
    return type(value) == "table" and not value.removed;
end

hook = {
    Add = function(event, identifier, fn)
        assert(identifier == "Garryscape.TerrainPreview");
        hooks[event] = fn;
    end
};

timer = {
    Remove = function() end,
    Create = function() end,
    Simple = function(delay, fn)
        assert(delay == 0);
        timers[#timers + 1] = fn;
    end
};

---@param name string
---@param default string
---@return ConVar
---@diagnostic disable-next-line: name-style-check
function CreateConVar(name, default)
    if name == "garryscape_terrain_draw_distance" then
        assert(default == "5");
        return {GetInt = function() return 5; end} --[[@as ConVar]];
    end
    if name == "garryscape_preview_model" then
        assert(default == "");
        return {
            GetString = function() return {Trim = function() return previewSelection; end}; end,
            Revert = function() previewSelection = default; end
        } --[[@as ConVar]];
    end
    assert(name == "garryscape_spawn_scenery" and default == "1");
    return {GetBool = function() return default == "1"; end} --[[@as ConVar]];
end

game = {
    GetMap = function() return map; end
};

file = {
    Read = function(path, realm)
        assert(realm == "GAME");
        if path == "data/garryscape/terrain_preview.json" then return "manifest"; end
        assert(neighborConfigs[path]);
        return path;
    end
};

util = {
    AddNetworkString = function() end,
    JSONToTable = function(value)
        if value == "manifest" then return config; end
        return neighborConfigs[value];
    end,
    IsValidModel = function(model)
        assert(type(model) == "string");
        return validModel;
    end
};

---@param key string
---@param value boolean
---@diagnostic disable-next-line: name-style-check
function SetGlobalBool(key, value)
    assert(key == "GarryscapeModelPreview" or key == "GarryscapeSceneryVisible");
    assert(type(value) == "boolean");
end
FCVAR_ARCHIVE, FCVAR_REPLICATED = 128, 8192;
bit = {bor = function() return 8320; end};
concommand = {Add = function() end};
--- Stub a global float write.
---@diagnostic disable-next-line: name-style-check
function SetGlobalFloat() end
--- Stub a global vector write.
---@diagnostic disable-next-line: name-style-check
function SetGlobalVector() end
--- Capture the active terrain radius.
---@param key string
---@param value integer
---@diagnostic disable-next-line: name-style-check
function SetGlobalInt(key, value)
    assert(key == "GarryscapeTerrainRadius");
    activeTerrainRadius = value;
end
MOVETYPE_NOCLIP = 8;
MOVETYPE_NONE, SOLID_NONE = 0, 0;
ents = {
    Create = function(class)
        assert(class == "prop_dynamic_override");
        local ent = {
            SetName = function(self, v) self.name = v; end,
            SetModel = function(self, v) self.model = v; end,
            SetPos = function(self, v) self.pos = v; end,
            SetNW2Int = function() end,
            SetNW2String = function() end,
            SetNW2Bool = function(self, k, v) self[k] = v; end,
            SetAngles = function(self, v) self.angles = v; end,
            SetKeyValue = function(self, k, v) self[k] = v; end,
            Spawn = function(self) self.spawned = true; end,
            SetSolid = function(self, v) self.solid = v; end,
            SetMoveType = function(self, v) self.moveType = v; end,
            DrawShadow = function(self, v) self.shadow = v; end,
            Remove = function(self) self.removed = true; end
        };

        entities[#entities + 1] = ent;
        return ent;
    end,
    FindByName = function(name)
        local result = {};
        for _, ent in ipairs(entities) do
            if IsValid(ent) and ent.name == name then result[#result + 1] = ent; end
        end
        return result;
    end
};

local function player()
    return {
        SetPos = function(self, value) self.pos = value; end,
        SetEyeAngles = function(self, value) self.eyeAngles = value; end,
        SetMoveType = function(self, value) self.moveType = value; end
    };
end

local function reset(whichMap, manifest, neighbors)
    hooks, timers, map, config = {}, {}, whichMap, manifest;
    neighborConfigs = neighbors or {};
    entities, errors, validModel = {}, {}, true;
    previewSelection = "";
    dofile(script);
end

local function flush()
    for _, fn in ipairs(timers) do
        fn();
    end

    timers = {};
end

reset("gm_construct", nil);
assert(next(hooks) == nil, "preview must not affect other maps");
reset("garryscape", {
    models = {{model = "models/garryscape/530/regions/50_50/concrete.mdl", solid = true}},
    sourceBounds = {{-100, -100, 0}, {100, 100, 370}},
    scenery = {placements = {{
        model = "models/garryscape/530/models/4645/solidmetal.mdl",
        position = {0, 0, 0},
        yaw = 0,
        solid = true
    }}}
});

hooks.InitPostEntity();
assert(#entities == 2, "scenery must spawn by default");
local scenery = entities[2];
assert(scenery.spawned and scenery.GarryscapeScenery);
assert(scenery.model == config.scenery.placements[1].model);
local terrain = entities[1];
assert(terrain.spawned and terrain.model == config.models[1].model);
assert(terrain.solid == "6" and terrain.GarryscapeTerrain);
assert(terrain.pos.x == 0 and terrain.pos.y == 0 and terrain.pos.z == -12000);
hooks.PostCleanupMap();
flush();
assert(terrain.removed and scenery.removed and #entities == 4 and entities[4].spawned);
assert(hooks.Think == nil and hooks.PostDrawOpaqueRenderables == nil);
local ply = player();
hooks.PlayerSpawn(ply);
assert(ply.pos == nil, "teleport must be deferred past PlayerSpawn");
flush();
assert(ply.pos.x == 0 and ply.pos.y == 0 and ply.pos.z == -10430);
assert(ply.moveType == MOVETYPE_NOCLIP);
assert(ply.eyeAngles.p == 89 and ply.eyeAngles.y == 0 and ply.eyeAngles.r == 0);
reset("garryscape", {models = {{model = "models/garryscape/2009scape/regions/50_50/concrete.mdl", solid = true}}});
ply = player();
hooks.PlayerSpawn(ply);
flush();
assert(ply.pos.z == -10400, "missing bounds use the above-terrain fallback");
local disconnected = player();
hooks.PlayerSpawn(disconnected);
disconnected.removed = true;
flush();
assert(disconnected.pos == nil);
validModel = false;
hooks.InitPostEntity();
assert(#entities == 0 and #errors == 1);
validModel = true;
hooks.InitPostEntity();
assert(entities[1].model == "models/garryscape/2009scape/regions/50_50/concrete.mdl");
local diagonalModel = "models/garryscape/530/regions/49_51/concrete.mdl";
reset("garryscape", {
    models = {{model = "models/garryscape/530/regions/50_50/concrete.mdl", solid = true}},
    neighbors = {{id = "49_51", offset = {-2800, 2800}}}
}, {
    ["data/garryscape/regions/49_51.json"] = {
        models = {{model = diagonalModel, solid = true}},
        scenery = {placements = {{
            model = "models/garryscape/530/models/4645/solidmetal.mdl",
            position = {20, -40, 60},
            yaw = 0,
            solid = true
        }}}
    }
});
hooks.InitPostEntity();
assert(#entities == 3 and entities[1].pos.x == 0 and entities[1].pos.y == 0);
assert(entities[2].model == diagonalModel and entities[2].solid == "6");
assert(entities[2].pos.x == -2800 and entities[2].pos.y == 2800 and entities[2].pos.z == -12000);
assert(entities[3].pos.x == -2780 and entities[3].pos.y == 2760 and entities[3].pos.z == -11940);
ply = player();
hooks.PlayerSpawn(ply);
flush();
assert(ply.pos.x == 0 and ply.pos.y == 0 and ply.pos.z > -10400);
reset("garryscape", {
    models = {},
    neighbors = {
        {id = "49_51", offset = {-2800, -2800}},
        {id = "51_49", offset = {2800, 2800}}
    }
}, {
    ["data/garryscape/regions/49_51.json"] = {
        models = {{model = diagonalModel, solid = true}}
    },
    ["data/garryscape/regions/51_49.json"] = {
        models = {{model = "models/garryscape/530/regions/51_49/concrete.mdl", solid = true}}
    }
});
hooks.InitPostEntity();
assert(#entities == 2 and #errors == 0);
assert(entities[1].pos.x == -2800 and entities[1].pos.y == -2800);
assert(entities[2].pos.x == 2800 and entities[2].pos.y == 2800);
ply = player();
hooks.PlayerSpawn(ply);
flush();
assert(ply.pos.x == 0 and ply.pos.y == 0, "missing center keeps the requested preview origin");
local targetModel = "models/garryscape/530/models/4645/solidmetal.mdl";
reset("garryscape", {
    models = {{model = "models/garryscape/530/regions/50_50/concrete.mdl", solid = true}},
    previewModel = "4645",
    scenery = {models = {{model = targetModel, solid = true}}, placements = {}}
});
hooks.InitPostEntity();
assert(#entities == 1 and entities[1].model == targetModel);
assert(entities[1].GarryscapeScenery and entities[1].solid == "6");
previewSelection = "no-such-model";
onPreviewChange();
assert(previewSelection == "" and #errors == 1);
previewSelection = targetModel;
onPreviewChange();
assert(previewSelection == targetModel and #errors == 1);

local waterIds, waterSpawnCount = {}, 0;
rawset(_G, "WLWater", {
    SpawnHullGroup = function(playerOwner, hulls)
        assert(playerOwner == nil);
        assert(#hulls == 32 or #hulls == 1);
        local hull = hulls[1];
        assert(#hull == 6);
        assert(hull[1].x == 5 and hull[1].y == 10 and hull[1].z == -12000);
        assert(hull[2].x == 5 and hull[2].y == 10 and hull[2].z == -12040);
        assert(hull[3].x == 15 and hull[3].y == 10 and hull[3].z == -11998);
        waterSpawnCount = waterSpawnCount + 1;
        waterIds[waterSpawnCount] = true;
        return waterSpawnCount;
    end,
    RemoveBox = function(id)
        assert(waterIds[id]);
        waterIds[id] = nil;
    end
});
local volumes = {};
for index = 1, 33 do
    volumes[index] = {surface = {{5, 10, 0}, {15, 10, 2}, {5, 20, 0}}, bottom = -40};
end
reset("garryscape", {
    models = {{model = "models/garryscape/2009scape/regions/50_50/water.mdl", solid = false}},
    waterVolumes = volumes
});
hooks.InitPostEntity();
assert(waterIds[1] and waterIds[2] and entities[1].spawned and entities[1].solid == "0");
hooks.PostCleanupMap();
assert(waterIds[1] and waterIds[2]);
flush();
assert(not waterIds[1] and not waterIds[2] and waterIds[3] and waterIds[4]);
assert(entities[1].removed and entities[2].spawned);
config.skipCollision = true;
hooks.PostCleanupMap();
flush();
assert(next(waterIds) == nil and waterSpawnCount == 4);

local function checkStreamingRadius(scale, expected)
    local regionSize = 4096 * scale;
    local fifthRing = "models/garryscape/2009scape/regions/55_50/concrete.mdl";
    reset("garryscape", {
        models = {{model = "models/garryscape/2009scape/regions/50_50/concrete.mdl", solid = false}},
        neighbors = {{id = "55_50", offset = {0, 5 * regionSize}}},
        regionSize = regionSize,
        skipCollision = true,
        terrainOnly = true
    }, {
        ["data/garryscape/regions/55_50.json"] = {models = {{model = fifthRing, solid = false}}}
    });
    hooks.InitPostEntity();
    assert(activeTerrainRadius == expected);
    assert(#entities == (expected == 5 and 2 or 1));
end
checkStreamingRadius(0.68, 5);
checkStreamingRadius(0.8, 4);
print("PASS: terrain spawning/cleanup, map guard, teleport, noclip and scale-dependent streaming radius");
