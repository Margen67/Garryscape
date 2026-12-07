-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Exercise teleport hooks without pretending to run the Source engine.
-- The test injects dynamic engine mocks under their original API names.
---@diagnostic disable: no-unknown
local script = "addons/garryscape/lua/autorun/server/garryscape_preview.lua";
local hooks, timers, map, config, entities, errors, validModel;
---@param x number
---@param y number
---@param z number
---@return Vector
---@diagnostic disable-next-line: name-style-check
function Vector(x, y, z)
    return {
        x, y, z,
        x = x,
        y = y,
        z = z
    } --[[@as Vector]];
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
    if name == "garryscape_preview_model" then
        assert(default == "");
        return {GetString = function() return {Trim = function() return ""; end}; end} --[[@as ConVar]];
    end
    assert(name == "garryscape_spawn_scenery" and default == "1");
    return {GetBool = function() return default == "1"; end} --[[@as ConVar]];
end

game = {
    GetMap = function() return map; end
};

file = {
    Read = function(path, realm)
        assert(path == "data/garryscape/terrain_preview.json" and realm == "GAME");
        return "manifest";
    end
};

util = {
    JSONToTable = function(value)
        assert(value == "manifest");
        return config;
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
    assert(key == "GarryscapeModelPreview" and type(value) == "boolean");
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

local function reset(whichMap, manifest)
    hooks, timers, map, config = {}, {}, whichMap, manifest;
    entities, errors, validModel = {}, {}, true;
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
local targetModel = "models/garryscape/530/models/4645/solidmetal.mdl";
reset("garryscape", {
    models = {{model = "models/garryscape/530/regions/50_50/concrete.mdl", solid = true}},
    previewModel = "4645",
    scenery = {models = {{model = targetModel, solid = true}}, placements = {}}
});
hooks.InitPostEntity();
assert(#entities == 1 and entities[1].model == targetModel);
assert(entities[1].GarryscapeScenery and entities[1].solid == "6");

local waterVolume, waterSpawnCount = nil, 0;
rawset(_G, "WLWater", {
    Spawn = function(playerOwner, mins, maxs)
        assert(playerOwner == nil);
        assert(waterVolume == nil);
        assert(mins.x == 5 and mins.y == 10 and mins.z == -12040);
        assert(maxs.x == 15 and maxs.y == 20 and maxs.z == -12000);
        waterSpawnCount = waterSpawnCount + 1;
        waterVolume = waterSpawnCount;
        return waterVolume;
    end,
    RemoveBox = function(id)
        assert(waterVolume == id);
        waterVolume = nil;
    end
});
reset("garryscape", {
    models = {{model = "models/garryscape/2009scape/regions/50_50/water.mdl", solid = false}},
    waterBounds = {{5, 10, -40}, {15, 20, 0}}
});
hooks.InitPostEntity();
assert(waterVolume == 1 and entities[1].spawned and entities[1].solid == "0");
hooks.PostCleanupMap();
assert(waterVolume == 1);
flush();
assert(waterVolume == 2 and entities[1].removed and entities[2].spawned);
print("PASS: terrain spawning/cleanup, map guard, missing-model diagnostic, teleport and noclip");
