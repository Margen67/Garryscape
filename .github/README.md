# Garryscape

Offline **2009Scape (RuneScape revision 530)** terrain conversion for Garry's Mod.
The Rust converter reads the native cache and exports a Blender preview launcher,
**DMX**, QC, and Source materials. PowerShell invokes Garry's Mod's StudioMDL to
produce one region model per surface property. **No SMD and no cache decoding inside GMod.**

The preview supports all four terrain floors and the underwater floor, scenery,
NPC and item placeholders, regional ambience, and terrain streaming.

## Windows / PowerShell 7.4+

Install [PowerShell 7.4 or newer](https://learn.microsoft.com/powershell/scripting/install/installing-powershell-on-windows),
[Rust through rustup](https://rustup.rs/) (the MSVC toolchain also needs
Visual Studio's C++ build tools and Windows SDK), Garry's Mod, and optionally
Blender. The repository pins **nightly-2026-11-19** with Clippy and rustfmt in
`rust-toolchain.toml`; rustup installs that toolchain on first use. The script
selects it from any working directory, including paths containing spaces. Run:

```powershell
./convert.ps1 regions 50 50
```

Install [shaderapidx12](https://github.com/Akabenko/shaderapidx12-gmod) 1.3.5,
Python 3.14+ and DXC on PATH before building the game addon. Launch 64-bit GMod
with `-insecure -shaderapi shaderapidx12 -w 640 -h 480` and enter `map garryscape`
after startup. Keep clustered lighting enabled for the flashlight.

Defaults:

| Setting | Path/value |
| --- | --- |
| Cache | `$env:USERPROFILE/2009scape/cache/runescape` |
| Max triangles per DMX body | 10316 (allowed range: 2400–10316, override with `-MaxTriangles` or `--max-triangles`) |
| Scale | `0.68` (allowed range `0.68`–`0.8`) |
| Namespace | `2009scape` |
| StudioMDL | `C:/Program Files (x86)/Steam/steamapps/common/GarrysMod/bin/win64/studiomdl.exe` |
| Addon | `C:/Program Files (x86)/Steam/steamapps/common/GarrysMod/garrysmod/addons/garryscape` |
| Working output | `output/` beside `convert.ps1` |

The addon default is the installed game’s `garrysmod/addons/garryscape` directory.
Use `-Addon` for a different Steam library. The script prints the destination
before compilation and does not edit game search paths or download a cache.

The cache must contain `main_file_cache.dat2` and its `main_file_cache.idx*` files
(a `LIVE/` subdirectory and `.dat` suffixes on index files are also accepted).
It remains read-only; every consumed group is checked against its reference CRC.
The 2009Scape Server repository is not needed for this milestone.

```powershell
# Export for Blender, without running StudioMDL or installing anything:
./convert.ps1 regions 50 50 -PreviewOnly

# Include the eight neighbors of 50/50 in the game and Blender previews:
./convert.ps1 regions 50 50 -Distance 1

# Preview the same area without scenery or Waterleveler volumes:
./convert.ps1 regions 50 50 -Distance 1 -TerrainOnly

# Explicit paths and scale:
./convert.ps1 regions 50 50 -Cache 'C:/Users/marge/2009scape/cache/runescape' -Scale 0.68

# Use revision number 530 instead of an RSPS namespace:
./convert.ps1 regions 50 50 -Name ''

# Override the installed addon location:
./convert.ps1 regions 50 50 -Addon 'D:/Steam/GarrysMod/garrysmod/addons/garryscape'

# Open the garryscape map to preview only a cooking pot:
./convert.ps1 regions 50 50 -PreviewModel 4645
```

Coordinates are mandatory. `-Help` lists all options. The Rust CLI also supports
`inspect-cache PATH`. Other regions may be requested, but 50/50 is the validation
target. An unsupported procedural texture operation prints a warning and uses a
neutral gray placeholder for the affected texture.

`-Distance 0` previews just the selected region. Each additional ring includes
the sides and corners. Models and collision stay in their own region directories.
Missing cache regions print a warning and leave gaps at their original positions.
Open the selected region's `open_in_blender.py` to see the whole layout as
separate collections, or load `garryscape` in the game to explore it.

`-TerrainOnly` (`--terrain-only` in the Rust CLI) skips scenery and Waterleveler
volumes. It keeps visible water, the terrain beneath it, and terrain collision.

## Output layout

For `regions 50 50`, namespace `2009scape`:

```text
output/
  2009scape/
    materials/garryscape/2009scape/<cache-texture-id>.vtf
    materials/models/garryscape/2009scape/
      regions/50_50/atlas.vtf
      regions/50_50/<material>.vmt
      regions/50_50/nonsolid_<index>/<material>.vmt
      models/<cache-model-id>/<material>.vmt
    models/garryscape/2009scape/
      regions/50_50/<surfaceprop>.{mdl,vvd,dx90.vtx,phy}
      regions/50_50/nonsolid_<index>.{mdl,vvd,dx90.vtx}
      models/<cache-model-id>/<model>.{mdl,vvd,dx90.vtx,phy}
    modelsrc/<cache-key>/<cache-model-id>/<variant>/
    modelsrc/regions/50_50/
      open_in_blender.py
      preview/50_50.blend  # created by the Blender launcher
      source/<surfaceprop>/
      source/nonsolid_<index>/
      manifest.json
      cache-crcs.json
      complete.json
      compiled.json
      compiled-tool.txt
```

The addon receives the models and materials required by placed scenery or the
selected model preview, along with terrain, compiled shaders, Lua, the license,
and the preview manifest. Generated assets are ignored by Git.

Each surface property compiles into its own model. Its QC splits render geometry
into bodies using the configured maximum triangle count.
The format is Source's `model 1` / `keyvalues2 1` DMX.

Use `./convert.ps1 regions 50 50 -SkipCollision` to export and install
terrain and scenery without physics meshes, ladder entities, or Waterleveler
volumes. Water visuals and scenery animations are still exported. Use
`--skip-collision` when invoking the Rust converter directly.

Each converter build through `convert.ps1` downloads the [Revision 530 rules](https://raw.githubusercontent.com/Margen67/sbox-mounts/refs/heads/rs/RuneScape/Code/Revision530/overrides.rules)
into `converter/target/overrides.rules`. Cargo merges the resolved fields over the
local defaults and keeps Source-specific hull recipes. For an offline Cargo build,
set `GARRYSCAPE_RULES` to an absolute path to a saved copy of the file.

Edit the fallback region texture-to-surface mapping in [overrides/2009scape/textures.json](../overrides/2009scape/textures.json).
Effect 4 identifies HD water automatically. A texture override can also mark
water or slime. The model uses the cache texture, and Waterleveler receives the
matching liquid type. Solid underwater terrain retains its surface property.

`./convert.ps1 regions 50 50 -Distance 5 -TerrainOnly` prepares the terrain
streaming prototype. An installed preview automatically uses terrain-only
streaming when its requested grid exceeds the map bounds. The server loads the
configured radius around the first player and caps it at the number of whole
region rings that fit at the chosen scale. Players and loaded terrain shift
together at region boundaries.
One invisible rectangular blocker fills each missing region from the bottom
of the map to the skybox. The Garryscape settings default to
five regions for terrain and 2000 Source units for scenery. Set the terrain
radius to one to test streaming with the nearest eight neighbors.

Full conversions use the installed 2009Scape server configs for music zones,
NPC spawn positions, and ground-item spawn positions. NPCs and items appear as
placeholder models. Native scenery sound definitions come from the cache.
The converter uses the installed 2009Scape client and Java 11 or newer to
export scenery sounds as WAV with their native PCM samples and sample rate.
Music is exported as MIDI. Garry's Mod's built-in audio player cannot play
MIDI. Use `-WorldConfig` or `-ClientJar` to point at a different installation.

The terrain collision budgets are 20,000 DMX vertices, 10,000 DMX triangles,
and 800,000 bytes of compiled `.phy` files across the region. Exceeding a
terrain budget prints a warning and continues. Standalone scenery models
still fail if they exceed those thresholds individually. The converter checks
DMX input before compilation. The launcher checks physics sizes before
installing both fresh builds and cached output.
The converter warns once per unmapped texture ID and uses concrete. StudioMDL
bakes each solid model's terrain hulls into its Source physics companion. The water model stays
non-solid, and [Waterleveler](https://github.com/Margen67/Waterleveler) adds
invisible convex volumes with flat tops and bottoms based on local underwater
terrain. A volume can extend under higher terrain where it cannot flood a dry
floor.

The converter retains the cache's shaped terrain triangles and the original
texture-repeat scale. It loads both the four-floor surface map (`m50_50`) and
its separate underwater terrain (`um50_50`). Underwater shoreline vertices follow
RT4's per-vertex surface-height flags, so banks join the riverbed without a gap.
Shaped vertices use RT4's HD bilinear height interpolation and integer rounding. It does not simplify faces, add
replacement geometry, split triangles for UV seams, or rasterize terrain shapes
and transitions into per-tile images. The coordinate conversion changes axes,
uses a region-local origin, and applies `-Scale`.

Terrain uses LUX_Custom with DX12 shaders compiled into `shaders/dxc` in the
installed addon. The model UVs select tile and layer records in a native-resolution
texture atlas. The exporter includes neighboring floor textures and interpolates
overlay masks across model boundaries. The shader applies model and clustered
lighting after blending. Water uses its translucent cache texture. The former
animated water and depth fog passes have been removed.

After a successful Windows install, the previous addon goes to the Recycle Bin.
If recycling is unavailable, the backup stays next to the installed addon.

Region 50/50 has **10,733 surface triangles and 742 underwater triangles**.
Regions and Blender previews share VTFs by cache texture ID. The exporter validates
cached encodings against the native pixels and records the VTF checksums.

### Static scenery

The region export reads scenery placements and model definitions from the cache.
Scenery source files in `output/<namespace>/modelsrc/` are shared across regions
for the same cache and build options. Compiled models and materials live in the
namespace's `models/` and `materials/` folders. Variants of a model share
identical materials. Each region keeps its placements and batch sources under
`modelsrc/regions/`. StudioMDL compiles placed models and standalone models
selected with `-PreviewModel`. Use `-PreviewModel ID` to install a standalone
model for scenery that normally appears only in a batch. Batch-only variants
write render DMX directly to the region batch. Animated models use one DMX
when their native poses can share a skinned mesh. For pose switching, opaque
materials whose meshes stay fixed are compiled once per model.
The addon spawns scenery by default using the cache's movement clipping flags.
Set `garryscape_spawn_scenery 0` before loading the map to disable it.
For XTEA-encrypted landscapes, the converter looks for the 2009Scape server’s
`xteas.json` beside the cache, under `data/configs`, or under
`singleplayer/game/data/configs` in the containing installation. Use
`-XteaKeys PATH` (Rust CLI: `--xtea-keys PATH`) for a file in a different
location or for an [OpenRS2 per-cache JSON export](https://archive.openrs2.org/api).
Plaintext landscapes need no key file. Missing or mismatched keys
are reported with the region and JS5 group ID.
The region exporter groups scenery before baking collision into regional models.
Collision batches preserve physics surfaces and player passability and merge
adjacent boxes where their combined volume is rectangular. Animated scenery keeps
its own visible model and uses regional collision. Terrain has its own physics
models. Only scenery selected with `-PreviewModel` gets standalone collision.

Set `garryscape_preview_model` to a model ID or its full installed path before
loading `garryscape` to inspect it by itself. The camera starts in noclip facing
the model. Set the variable to `region` to bypass an installed `-PreviewModel`
selection. Cache model IDs use `models/garryscape/<namespace>/models/<id>/`.
Solid models use their surface property in the filename. Non-solid models use
`none.mdl` for the base asset and an unprefixed variant ID for other assets.
Bank booth glass and frames export as separate models with their own materials
and baked collision. Staircase treads use separate baked convex hulls.
Models share cache-ID VTFs with the terrain wherever they use the same texture.
The exporter keeps strongly contrasting face colors on a shared texture in
separate material groups, within the model material budget.

Edit [overrides/2009scape/models.json](../overrides/2009scape/models.json) to control baked scenery
collision. A `surfaceprop` array with an explicit surface enables collision. Omit
the array to use the cache's clipping flag. A collidable model part without an explicit
surface inherits one if all its texture IDs map to the same surface in
[overrides/2009scape/textures.json](../overrides/2009scape/textures.json). Otherwise
it uses concrete. A two-part glass asset lists its frame surface first and glass
second. A `water` surface or `"solid": false` disables collision. Set
`"solid": "passableToPlayers"` to keep physics collision while letting players through.
`"solid": true` is rejected. An optional `opacityScale` from 0
to 1 multiplies native face opacity on models with layered transparency.

Omit `complexity` for automatic collision. Options include `box`, `treads`,
`leveltreads`, `profile`, `shell`, and `panels`. A collision `profile`
uses a few prisms fitted to the model's outline. Set `sections` to control
subdivision, `axis` to follow a diagonal wall, or `splitFacade` to fit the
front and back of a support independently. The optional `maxPieces` limits
the hull count. The global DMX and PHY limits still apply.

Region previews batch static scenery into shared compiled models. Collidable
batches are grouped by surface property, player clipping, and location within
the region. The collision model keeps independent convex hulls, and regional
scenery batches are exempt from Garryscape's collision budgets. StudioMDL
still limits a compiled batch to 64 materials. Pane opacity is baked into the
material. Ladders keep their native climb entities when their models are batched. Animated scenery uses a separate model with native poses and timing
compiled into its idle sequence. Single-model preview uses the original cache
model IDs. Terrain, scenery, and single-model preview props disable dynamic
shadow casting.

The Garryscape Settings panel under Utilities controls terrain and object
hover glow separately and selects the HD tan, black, or disabled skybox. Right-clicking either prints its model path to the
client console.

Under **Utilities → Garryscape → Settings**, **Show model IDs** draws nearby
cache model IDs in the world, including the original placements of batched scenery.

The converter writes VMTs for placed models and batches. Standalone previews
materialize their VMTs from the shared scenery material catalog on demand.
Compatible cache animations use one DMX containing the skin and its pose tracks.
Animations with changing materials, visibility or geometry that cannot be skinned
faithfully retain their cache pose switches.

### Blender preview

Install [Blender Source Tools++](https://ficool2.github.io/HammerPlusPlus-Website/tools.html)
in Blender, then double-click `open_in_blender.py` in the exported region folder.
The launcher looks for Blender on `PATH` and in Steam's default Windows install
location. It assembles the terrain and scenery DMXs, reads the VMTs and VTFs,
and saves a packed `.blend` in `preview/`. The saved scene uses one Eevee sample
and disables temporal reprojection. Animated scenery is shown in its first visible pose.

```powershell
python tools/open_in_blender.py output/2009scape/modelsrc/regions/50_50/manifest.json
```

Unchanged input and configuration reuse converted files. Each compiled model
is cached by the StudioMDL executable, compiler settings, QC, referenced DMX
files, and material definitions.
Older converter versions and layouts trigger a rebuild. Missing or changed
shared textures also invalidate the region preview.
Changing the StudioMDL executable triggers compilation again; `-Rebuild` forces
both conversion and compilation.
The fingerprint includes converter executable contents, cache-file timestamps
and sizes, region, namespace, and scale. Use `-Rebuild` after manually replacing
cache data while preserving its timestamps, or to regenerate deliberately.
Failed StudioMDL inputs and logs are retained, and a failed build is not installed.
After a successful build (including reuse of a verified compiled model), the
script stages the addon, deletes the entire destination `garryscape` addon folder,
and replaces it with this build. Stale files and previously installed regions
are removed. Compilation or staging failures preserve the previous installation;
`-PreviewOnly` never replaces it.

## Map preview

On **`garryscape.bsp` only**, the server Lua script enables noclip and teleports players on spawn
**1,200 units above the exported terrain bounds**, looking down at **`89 0 0`**.
It uses the installed manifest to calculate that position, with `0 0 -10400` as
its fallback. This follows the request to place the camera above the terrain
instead of the originally specified `0 0 -13200`.

Lua automatically spawns the compiled region models at **`0 0 -12000`** and
replaces them after map cleanup. The native Source entity handles rendering;
Lua does not decode cache files or perform per-frame rendering.
Other maps are unaffected. Toggle noclip off when you want to walk on the terrain.

## Validation

```powershell
cargo fmt --manifest-path converter/Cargo.toml --all -- --check
cargo test --locked --manifest-path converter/Cargo.toml
cargo clippy --locked --manifest-path converter/Cargo.toml --all-targets -- -D warnings
./convert.ps1 regions 50 50 -Cache /path/to/cache -PreviewOnly
python tests/validate_region.py output/2009scape/modelsrc/regions/50_50
python tests/test_script.py
python tests/test_preview.py  # optional liblua 5.3/5.4 for the lifecycle harness
```

CI checks GitHub Actions workflows with [actionlint](https://github.com/rhysd/actionlint).
Run `actionlint` from the repository root to run the same workflow checks locally.

PowerShell linting uses PSScriptAnalyzer 1.25.0 and
`PSScriptAnalyzerSettings.psd1` in Windows CI. Run it locally with:

```powershell
Invoke-ScriptAnalyzer -Path ./convert.ps1 -Settings ./PSScriptAnalyzerSettings.psd1
```

For GLua linting, install [GLuaFixer](https://github.com/FPtje/GLuaFixer) and
run `glualint lint addons tests` from the repository root. The linter reads
`glualint.json` automatically.

The GMod LuaLS workflow uses Garry's Mod API definitions and checks all source
files using `.luarc.json`. Enabled diagnostic groups fail CI on findings.
Lua identifiers use camelCase, with engine API names preserved. Spell checking
is disabled, and LuaLS's table brace spacing matches GLuaFixer.

Run `ruff check .` to lint Python and `ruff format .` to apply formatting.
Windows CI runs linting and `ruff format --check .` using `ruff.toml`.

Checks also runs `python -m pyright` with the Blender 4.3 API stubs and
`cargo deny --manifest-path converter/Cargo.toml --config deny.toml --locked check`
against the Windows x64 dependency graph. The dependency policy checks RustSec
advisories, licenses, duplicate versions, and package sources.

The reusable Checks workflow runs formatting, linting, dependency update
reporting, and Rust tests. It checks both Cargo profiles on Windows x64 with
the pinned nightly toolchain and runs GMod LuaLS through the upstream workflow
on Ubuntu. The Windows x64 build waits for Checks to pass, then builds the
debug (`dev`) and optimized (`release`) profiles. Only the release build
uploads **garryscape-convert-windows-x64.7z**. `convert.ps1` builds and runs
the optimized release converter.
No RuneScape cache or compiled game assets are needed or uploaded by CI.

`converter/Cargo.toml` enables all 63 opt-in compiler lints in the pinned nightly
toolchain (Rust 1.102.0-nightly), plus every public Clippy group: `all`,
`pedantic`, `nursery`, `restriction`, and `cargo`. Default compiler errors and
Clippy correctness errors retain their severity. Clippy checks run with
`cargo clippy`; ordinary builds run the compiler checks.

Clippy passes with `-- -D warnings`, and CI enforces that gate. Conflicting
style pairs select one convention, documented in `Cargo.toml`: for example,
`unreachable_pub` stays enabled while `redundant_pub_crate` is disabled. Global
exceptions are limited to conflicting rules and checks unsuitable for this CLI
(such as requiring `alloc` imports in a std binary or forbidding single-use
helpers). Native arithmetic, protocol endianness, validated table indexing,
CLI output and exact equality use local `#[allow(..., reason = "...")]`
attributes on the relevant items. Tests scope their fixture/unwrap exceptions
to test modules. The crate also documents exceptions for the nightly lint
feature gates.
No blanket `allow(warnings)` or Clippy group suppression is used.

Rust has no universal `-Wall` group, so the explicit opt-in list needs updating
when new compiler lints become available.
Nightly-only lint feature gates are enabled explicitly in the converter crate;
no `RUSTC_BOOTSTRAP` override is used. Run Cargo commands from the repository
root or its `converter` directory to select the pinned toolchain automatically.

For visual inspection, use the Blender loader above; Blender is not required to
convert or compile. PowerShell can export the inputs using `-PreviewOnly` on Linux; actual
Windows StudioMDL and in-game rendering must be checked on Windows. Automated
script tests use POSIX fixtures with PowerShell and a fake compiler to verify orchestration, not to claim a real
MDL compilation. The Lua harness checks map isolation, terrain spawning and
cleanup, missing-model diagnostics, and deferred player placement with noclip.

## References

- [2009Scape RT4 client](https://gitlab.com/2009scape/rt4-client): revision-530 map,
  floor, procedural texture and material behavior.
- [2009Scape server](https://gitlab.com/2009scape/2009scape): reference for later
  gameplay milestones, not required at runtime now.
- [rs-map-viewer](https://github.com/dennisdev/rs-map-viewer): shaped tile tables
  and procedural texture algorithms. Adapted portions retain its BSD-2-Clause
  notice in [third_party/rs-map-viewer-LICENSE](../third_party/rs-map-viewer-LICENSE).

## License

The converter and Lua addon source are licensed under the GNU Affero General
Public License, version 3 or later ([AGPL-3.0-or-later](../LICENSE)). Adapted rs-map-viewer code
retains its BSD-2-Clause notice in `third_party/rs-map-viewer-LICENSE`.
Game/cache assets are not included or relicensed by this repository.
