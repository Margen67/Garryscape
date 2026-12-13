-- SPDX-License-Identifier: AGPL-3.0-or-later
local ambientVolume = CreateClientConVar("garryscape_ambient_volume", "0.7", true, false,
    "Volume of cache scenery sounds.", 0, 1);
local musicVolume = CreateClientConVar("garryscape_music_volume", "0.5", true, false,
    "Volume of cache music.", 0, 1);
if game.GetMap():lower() ~= "garryscape" then return; end

local audioRoot = file.Read("data/garryscape/audio_root.txt", "GAME");
if not audioRoot then return; end

---@class GarryscapeAmbient
---@field position number[]
---@field half number[]
---@field range integer
---@field loopSound? integer
---@field delay integer[]
---@field clips integer[]
---@class GarryscapeMusicZone
---@field id integer
---@field bounds number[]
---@field exclusions number[][]
---@class GarryscapeAudioRegion
---@field regionSize? number
---@field neighbors? GarryscapePreviewNeighbor[]
---@field world? {ambience: GarryscapeAmbient[], music: GarryscapeMusicZone[]}
---@class GarryscapeAmbientState
---@field source GarryscapeAmbient
---@field point Vector
---@field range number
---@field volume number
---@field loop? IGModAudioChannel
---@field clip? IGModAudioChannel
---@field looping? boolean
---@field loadingClip? boolean
---@field time? number

local manifest = file.Read("data/garryscape/terrain_preview.json", "GAME");
if not manifest then return; end
local anchor = util.JSONToTable(manifest, true) --[[@as GarryscapeAudioRegion?]];
if not anchor or not anchor.regionSize then return; end
local tileSize = anchor.regionSize / 64;
local ambientCellSize = anchor.regionSize;
local origin = Vector(0, 0, -12000);
---@type table<number, table<number, GarryscapeAmbientState[]>>
local ambience = {};
---@type {zone: GarryscapeMusicZone, origin: Vector, track: integer?}[]
local music = {};

---@param state GarryscapeAmbientState
local function indexAmbient(state)
    -- A source can be heard outside its placement cell.
    local reach = state.range + tileSize;
    local x, y = state.point.x, state.point.y;
    local halfX, halfY = state.source.half[1] + reach, state.source.half[2] + reach;
    for cellX = math.floor((x - halfX) / ambientCellSize), math.floor((x + halfX) / ambientCellSize) do
        local column = ambience[cellX] or {};
        ambience[cellX] = column;
        for cellY = math.floor((y - halfY) / ambientCellSize), math.floor((y + halfY) / ambientCellSize) do
            local cell = column[cellY] or {};
            column[cellY] = cell;
            cell[#cell + 1] = state;
        end
    end
end

---@param region GarryscapeAudioRegion
---@param offset Vector
local function addRegion(region, offset)
    if not region.world then return; end
    for _, source in ipairs(region.world.ambience) do
        if source.range > 0 then
            local position = source.position;
            indexAmbient({
                source = source,
                point = offset + Vector(position[1], position[2], position[3]),
                range = source.range * tileSize,
                volume = 0
            });
        end
    end
    for _, zone in ipairs(region.world.music) do
        local available = file.Exists(audioRoot .. "music/" .. zone.id .. ".wav", "GAME");
        music[#music + 1] = {zone = zone, origin = offset, track = available and zone.id or nil};
    end
end

addRegion(anchor, origin);
for _, neighbor in ipairs(anchor.neighbors or {}) do
    local data = file.Read("data/garryscape/regions/" .. neighbor.id .. ".json", "GAME");
    local region = data and util.JSONToTable(data, true) --[[@as GarryscapeAudioRegion?]];
    if region then addRegion(region, origin + Vector(neighbor.offset[1], neighbor.offset[2], 0)); end
end

---@param channel? IGModAudioChannel
local function stop(channel)
    if channel and channel:IsValid() then channel:Stop(); end
end

---@param state GarryscapeAmbientState
local function quiet(state)
    stop(state.loop);
    stop(state.clip);
    state.volume, state.loop, state.clip = 0, nil, nil;
    state.time = nil;
end

---@param state GarryscapeAmbientState
---@param listener Vector
---@param gain number
---@return number
local function audibleVolume(state, listener, gain)
    local source = state.source;
    if math.abs(listener.z - state.point.z) > tileSize then return 0; end
    local distance = math.max(0, math.abs(listener.x - state.point.x) - source.half[1])
        + math.max(0, math.abs(listener.y - state.point.y) - source.half[2]);
    return gain * math.Clamp(1 - math.max(0, distance - tileSize) / state.range, 0, 1);
end

---@param state GarryscapeAmbientState
---@param volume number
---@param now number
local function updateAmbience(state, volume, now)
    local source = state.source;
    local volumeChanged = volume ~= state.volume;
    state.volume = volume;
    if state.loop and state.loop:IsValid() then
        if volumeChanged then state.loop:SetVolume(volume); end
    elseif source.loopSound and not state.looping then
        state.looping = true;
        sound.PlayFile(audioRoot .. "loops/" .. source.loopSound .. ".wav", "noplay noblock", function(channel)
            state.looping = false;
            if not IsValid(channel) then return; end
            if state.volume == 0 then channel:Stop(); return; end
            channel:SetVolume(state.volume);
            channel:EnableLooping(true);
            channel:Play();
            state.loop = channel;
        end);
    end
    if state.clip and state.clip:IsValid() and state.clip:GetState() ~= GMOD_CHANNEL_STOPPED then
        if volumeChanged then state.clip:SetVolume(volume); end
        return;
    end
    if #source.clips == 0 or state.loadingClip then return; end
    if not state.time then
        local minimum, maximum = source.delay[1], math.max(source.delay[1], source.delay[2]);
        state.time = now + math.Rand(minimum, maximum) * 0.02;
    elseif now >= state.time then
        state.time = nil;
        state.loadingClip = true;
        local id = source.clips[math.random(#source.clips)];
        sound.PlayFile(audioRoot .. "effects/" .. id .. ".wav", "noplay", function(channel)
            state.loadingClip = false;
            if not IsValid(channel) then return; end
            if state.volume == 0 then channel:Stop(); return; end
            channel:SetVolume(state.volume);
            channel:Play();
            state.clip = channel;
        end);
    end
end

---@param point Vector
---@param bounds number[]
---@return boolean
local function inside(point, bounds)
    return point.x > bounds[1] and point.y >= bounds[2] and point.x <= bounds[3] and point.y < bounds[4];
end

---@param listener Vector
---@return integer?
local function trackAt(listener)
    for _, entry in ipairs(music) do
        local point = listener - entry.origin;
        if inside(point, entry.zone.bounds) then
            local excluded = false;
            for _, bounds in ipairs(entry.zone.exclusions) do
                if inside(point, bounds) then excluded = true; break; end
            end
            if not excluded then return entry.track; end
        end
    end
end

---@type IGModAudioChannel?
local song;
---@type integer?
local currentTrack;
local songGeneration, loadingSong = 0, false;

---@param track? integer
local function updateMusic(track)
    if currentTrack ~= track then
        stop(song);
        song, currentTrack, loadingSong = nil, track, false;
        songGeneration = songGeneration + 1;
    end
    if not track or loadingSong then return; end
    if song and song:IsValid() and song:GetState() ~= GMOD_CHANNEL_STOPPED then
        song:SetVolume(musicVolume:GetFloat());
        return;
    end
    local generation = songGeneration;
    loadingSong = true;
    sound.PlayFile(audioRoot .. "music/" .. track .. ".wav", "noplay", function(channel)
        if generation ~= songGeneration then
            if IsValid(channel) then channel:Stop(); end
            return;
        end
        loadingSong = false;
        if not IsValid(channel) then return; end
        song = channel;
        song:SetVolume(musicVolume:GetFloat());
        song:Play();
    end);
end

---@type table<GarryscapeAmbientState, boolean>
local activeAmbience = {};
---@type table<GarryscapeAmbientState, boolean>
local nextAmbience = {};

---@param listener Vector
---@param gain number
---@param now number
local function updateNearbyAmbience(listener, gain, now)
    ---@type GarryscapeAmbientState[]?
    local nearby;
    if gain > 0 then
        local column = ambience[math.floor(listener.x / ambientCellSize)];
        if column then nearby = column[math.floor(listener.y / ambientCellSize)]; end
    end
    if nearby then
        for _, state in ipairs(nearby) do
            local volume = audibleVolume(state, listener, gain);
            if volume > 0 then
                nextAmbience[state] = true;
                updateAmbience(state, volume, now);
            end
        end
    end
    for state in pairs(activeAmbience) do
        if not nextAmbience[state] then quiet(state); end
        activeAmbience[state] = nil;
    end
    activeAmbience, nextAmbience = nextAmbience, activeAmbience;
end

timer.Create("Garryscape.Audio", 0.1, 0, function()
    local ply = LocalPlayer();
    if not IsValid(ply) then return; end
    local preview = GetGlobalBool("GarryscapeModelPreview");
    local listener, now = ply:GetPos(), CurTime();
    local gain = not preview and GetGlobalBool("GarryscapeSceneryVisible") and ambientVolume:GetFloat() or 0;
    updateNearbyAmbience(listener, gain, now);
    updateMusic(not preview and musicVolume:GetFloat() > 0 and trackAt(listener) or nil);
end);
