# Garryscape

PowerShell 7.4+ · `./convert.ps1 regions 50 50` builds and installs Lumbridge. Use `-PreviewOnly` to avoid installation, or set both `-Output` and `-Addon` for isolated builds. See `./convert.ps1 -Help`.

- `46_53` exercises invisible scenery with collision and missing music. `48_48` tests water leaks. Check diagonal crossings when changing streaming.
- Terrain and scenery use separate baked collision. The experimental `lumbridge_terrain_collision_probe` addon rebuilds VPhysics from baked meshes. Disable it before testing normal terrain.
- Stock GMod played SynthSound WAVs. Exported MIDI needs a player.

## 2009Scape revision 530

- [RT4 client](https://gitlab.com/2009scape/rt4-client) for rendering, animation and audio. [Server](https://gitlab.com/2009scape/2009scape) for spawns and music zones.
- [RSMV](https://github.com/skillbert/rsmv) for model and UV comparisons. [OpenRS2](https://archive.openrs2.org/) for cache metadata and key formats.
- Local inputs under `%USERPROFILE%/2009scape/` include `cache/runescape`, `2009scape.jar` and `singleplayer/game/data`.