# Garryscape

## Session handoff

- Run commands from the repo root. Rust conversion lives in `converter/src`, game Lua in `addons/garryscape/lua`. PowerShell runs StudioMDL.
- Preserve cache audio without re-encoding or resampling.

## DX12 terrain

- Install shaderapidx12 1.3.5, DXC and Python 3.14+ (compression.zstd). Start Win64 with `-insecure -shaderapi shaderapidx12 -w 640 -h 480`, then enter `map garryscape` after the menu loads. Avoid `+map`.
- `./convert.ps1 regions 50 50 -TerrainOnly` installs the Garryscape addon. DXC compiles SM6.4 from shadersrc. The LUX material samples a per-region native-resolution atlas as sRGB and linear controls. UVs encode layer and tile. Keep clustered lighting enabled for projected lights.
- StudioMDL compiles terrain collision into each solid model's .phy companion. The Lua mesh experiment crashed VPhysics during region streaming and was retired.

## Conversion and testing

PowerShell 7.4+ · `./convert.ps1 regions 50 50` builds and installs Lumbridge. Use `-PreviewOnly` to avoid installation, or set both `-Output` and `-Addon` for isolated builds. See `./convert.ps1 -Help`.

- `46_53` exercises invisible scenery with collision and missing music. `48_48` tests water leaks. Check diagonal crossings when changing streaming.
- Stock GMod played SynthSound WAVs. Exported MIDI needs a player.

## 2009Scape revision 530

- [RT4 client](https://gitlab.com/2009scape/rt4-client) for rendering, animation and audio. [Server](https://gitlab.com/2009scape/2009scape) for spawns and music zones.
- [RSMV](https://github.com/skillbert/rsmv) for model and UV comparisons. [OpenRS2](https://archive.openrs2.org/) for cache metadata and key formats.
- Local inputs under `%USERPROFILE%/2009scape/` include `cache/runescape`, `2009scape.jar` and `singleplayer/game/data`.

## Shared Revision 530 overrides

- The PowerShell build downloads the published rs branch rules. Cargo compiles them into the converter, so a changed rule invalidates cached exports. Local JSON keeps Source-specific hull, animation and material options.
- Shared ceramic and fabric surfaces map to tile and cloth. Model texture exceptions can exclude collision or use a separate player-passable physics model.
- The server checks player bounds against placed scenery fire triangles every 0.1 seconds when present. The default burn interval is 0.6 seconds. Moving scenery uses its initial pose for these checks.
