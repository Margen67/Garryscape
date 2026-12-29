# Garryscape

## Session handoff

- Run commands from the repo root. Rust conversion lives in `converter/src`, game Lua in `addons/garryscape/lua`. PowerShell runs StudioMDL.
- The temporary `garrysmod/addons/lumbridge_terrain_collision_probe` was installed at handoff. Disable it before normal terrain tests.
- The original Lumbridge probe rebuilt six meshes from baked physics and matched the baseline within 0.001 HU. The independent DMX test below uses baked physics only for the initial comparison.
- Preserve cache audio without re-encoding or resampling.

## Lumbridge terrain collision probe

- Use an isolated addon containing the compiled 50_50 terrain models and materials. Copy `tests/terrain_probe.lua` into its `lua/autorun/` as the only probe. Copy each terrain `source/<surface>/collision.dmx` to `garryscape_probe/<surface>.dmx` in the addon for concrete, dirt, grass, gravel, tile and wood.
- Launch with `-insecure -console`, then enter `map garryscape` in the game console. Passing `+map` at launch failed here. Read `garrysmod/data/garryscape/dmx_terrain_collision_test.txt`.
- The Lua probe builds only the top faces of the DMX hulls on both client and server (4,597 triangles). Undersides and side walls are intentionally omitted. Keep baked collision for streaming.
- On 50_50, 512 short player hull sweeps took 98 ms versus 368 ms with closed meshes (16,398 triangles). All 729 downward rays and 729 hull traces hit with maximum differences of 0.104 and 0.187 HU from baked terrain. These are trace timings, not frame times.
- A previous PhysicsInitMultiConvex trial exited after dirt. Running with the baked baseline files absent remains untested.

## Conversion and testing

PowerShell 7.4+ · `./convert.ps1 regions 50 50` builds and installs Lumbridge. Use `-PreviewOnly` to avoid installation, or set both `-Output` and `-Addon` for isolated builds. See `./convert.ps1 -Help`.

- `46_53` exercises invisible scenery with collision and missing music. `48_48` tests water leaks. Check diagonal crossings when changing streaming.
- Terrain and scenery use separate baked collision.
- Stock GMod played SynthSound WAVs. Exported MIDI needs a player.

## 2009Scape revision 530

- [RT4 client](https://gitlab.com/2009scape/rt4-client) for rendering, animation and audio. [Server](https://gitlab.com/2009scape/2009scape) for spawns and music zones.
- [RSMV](https://github.com/skillbert/rsmv) for model and UV comparisons. [OpenRS2](https://archive.openrs2.org/) for cache metadata and key formats.
- Local inputs under `%USERPROFILE%/2009scape/` include `cache/runescape`, `2009scape.jar` and `singleplayer/game/data`.
