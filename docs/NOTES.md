# Garryscape

## Session handoff

- Run commands from the repo root. Rust conversion lives in `converter/src`, game Lua in `addons/garryscape/lua`. PowerShell runs StudioMDL.
- The temporary `garrysmod/addons/lumbridge_terrain_collision_probe` was installed at handoff. Disable it before normal terrain tests.
- The Lumbridge probe rebuilt six VPhysics meshes from baked `.phy` triangles on client and server. All 729 rays and 729 player hull traces matched within 0.001 HU. A build independent of `.phy` remains untested.
- Preserve cache audio without re-encoding or resampling.

## Conversion and testing

PowerShell 7.4+ · `./convert.ps1 regions 50 50` builds and installs Lumbridge. Use `-PreviewOnly` to avoid installation, or set both `-Output` and `-Addon` for isolated builds. See `./convert.ps1 -Help`.

- `46_53` exercises invisible scenery with collision and missing music. `48_48` tests water leaks. Check diagonal crossings when changing streaming.
- Terrain and scenery use separate baked collision.
- Stock GMod played SynthSound WAVs. Exported MIDI needs a player.

## 2009Scape revision 530

- [RT4 client](https://gitlab.com/2009scape/rt4-client) for rendering, animation and audio. [Server](https://gitlab.com/2009scape/2009scape) for spawns and music zones.
- [RSMV](https://github.com/skillbert/rsmv) for model and UV comparisons. [OpenRS2](https://archive.openrs2.org/) for cache metadata and key formats.
- Local inputs under `%USERPROFILE%/2009scape/` include `cache/runescape`, `2009scape.jar` and `singleplayer/game/data`.