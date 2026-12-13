# SPDX-License-Identifier: AGPL-3.0-or-later
#Requires -Version 7.4

[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Position = 0)][string]$Kind,
    [Parameter(Position = 1)][string]$X,
    [Parameter(Position = 2)][string]$Y,
    [string]$Cache,
    [string]$XteaKeys,
    [string]$WorldConfig,
    [string]$ClientJar,
    [double]$Scale = 0.68,
    [string]$MaxTriangles = '10316',
    [string]$Name = '2009scape',
    [string]$Output = (Join-Path $PSScriptRoot 'output'),
    [string]$StudioMdl = 'C:/Program Files (x86)/Steam/steamapps/common/GarrysMod/bin/win64/studiomdl.exe',
    [string]$Addon = 'C:/Program Files (x86)/Steam/steamapps/common/GarrysMod/garrysmod/addons/garryscape',
    [string]$PreviewModel,
    [string]$Distance = '0',
    [switch]$PreviewOnly,
    [switch]$TerrainOnly,
    [switch]$SkipCollision,
    [switch]$Rebuild,
    [Alias('h')][switch]$Help
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$PSNativeCommandArgumentPassing = 'Standard'

function Lock-ModelLibrary {
    param([string]$Path)

    $deadline = [DateTime]::UtcNow.AddMinutes(5)
    while ($true) {
        try {
            return [IO.File]::Open($Path, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
        }
        catch [IO.IOException] {
            if ([DateTime]::UtcNow -ge $deadline) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
}

function Get-FullPath {
    param([string]$Path)

    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Resolve-LinkedPath {
    param([string]$Path)

    $root = [IO.Path]::GetPathRoot($Path)
    $resolved = $root
    foreach ($part in ($Path.Substring($root.Length) -split '[/\\]')) {
        if (!$part) { continue }
        $resolved = Join-Path $resolved $part
        if (Test-Path -LiteralPath $resolved) {
            $item = Get-Item -LiteralPath $resolved -Force
            $target = $item.ResolveLinkTarget($true)
            if ($null -ne $target) { $resolved = $target.FullName }
        }
    }
    $resolved
}

function Copy-Asset {
    param([string]$Source, [string]$Destination)

    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Destination))
    if (![IO.File]::Exists($Destination)) { [IO.File]::Copy($Source, $Destination) }
}

function Get-CompileInputHash {
    param([string]$Path)

    $digest = $compileInputHashes[$Path]
    if (!$digest) {
        $digest = (Get-FileHash -LiteralPath $Path).Hash
        $compileInputHashes.Add($Path, $digest)
    }
    $digest
}

function Get-ModelCompileSignature {
    param([string]$Qc, [string[]]$Materials, [bool]$Solid)

    $lines = [Collections.Generic.List[string]]::new()
    $lines.Add($toolSignature)
    $lines.Add("solid=$Solid")
    $lines.Add((Get-CompileInputHash $Qc))
    $references = [regex]::Matches([IO.File]::ReadAllText($Qc), '"([^"\r\n]+\.dmx)"')
    foreach ($file in ($references | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique)) {
        $digest = Get-CompileInputHash (Join-Path ([IO.Path]::GetDirectoryName($Qc)) $file)
        $lines.Add("$file $digest")
    }
    foreach ($material in ($Materials | Sort-Object -Unique)) {
        $digest = Get-CompileInputHash (Join-Path $namespaceOutput $material)
        $lines.Add("$material $digest")
    }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($lines -join "`n"))
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
}

function Install-RegionAudio {
    param([string]$Staged, [string]$NamespaceOutput)

    $data = Join-Path $Staged 'data/garryscape'
    $manifests = @((Get-Item -LiteralPath (Join-Path $data 'terrain_preview.json')))
    if (Test-Path -LiteralPath (Join-Path $data 'regions')) {
        $manifests += Get-ChildItem -LiteralPath (Join-Path $data 'regions') -Filter '*.json' -File
    }
    $requests = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($file in $manifests) {
        $region = Get-Content -LiteralPath $file.FullName -Raw | ConvertFrom-Json
        foreach ($ambient in $region.world.ambience) {
            if ($null -ne $ambient.loopSound) { [void]$requests.Add("loops $($ambient.loopSound)") }
            foreach ($clip in $ambient.clips) { [void]$requests.Add("effects $clip") }
        }
        foreach ($track in $region.world.music) { [void]$requests.Add("music $($track.id)") }
    }
    if (!$requests.Count) { return }
    $java = Get-Command java -CommandType Application -TotalCount 1 -ErrorAction SilentlyContinue
    if (!$java -or !$ClientJar -or ![IO.File]::Exists($ClientJar)) {
        Write-Warning 'Scenery audio requires Java 11+ and the installed 2009Scape client JAR. Pass -ClientJar PATH.'
        return
    }
    $source = Join-Path $PSScriptRoot 'tools/ExportCacheAudio.java'
    $inputs = Join-Path $NamespaceOutput 'modelsrc/audio-requests.txt'
    $relative = "sound/garryscape/$Name"
    $cacheDirectory = $Cache
    if (Test-Path -LiteralPath (Join-Path $Cache 'LIVE') -PathType Container) {
        $cacheDirectory = Join-Path $Cache 'LIVE'
    }
    $audioInputs = @(
        (Get-FileHash -LiteralPath $source).Hash
        (Get-FileHash -LiteralPath $ClientJar).Hash
        (Get-ChildItem -LiteralPath $cacheDirectory -File -Filter 'main_file_cache.*' |
            Sort-Object Name | ForEach-Object { "$($_.FullName) $($_.Length) $($_.LastWriteTimeUtc.Ticks)" })
    ) -join "`n"
    $audioHash = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($audioInputs))
    $key = [Convert]::ToHexString($audioHash).Substring(0, 16).ToLowerInvariant()
    $audio = Join-Path $NamespaceOutput "$relative/$key"
    [IO.File]::WriteAllLines($inputs, [string[]]($requests | Sort-Object))
    $files = & $java.Source --class-path $ClientJar $source $Cache $audio $inputs
    if ($LASTEXITCODE) { throw "Cache audio export failed (exit $LASTEXITCODE)." }
    $playback = [ordered]@{}
    foreach ($file in $files) {
        $path = "$relative/$key/$file"
        Copy-Asset (Join-Path $audio $file) (Join-Path $Staged $path)
        if ($file -match '^(loops|effects|music)/\d+\.wav$') {
            $playback[$file.Substring(0, $file.Length - 4)] = $path
        }
    }
    [IO.File]::WriteAllText((Join-Path $data 'audio_files.json'), (ConvertTo-Json -InputObject $playback -Compress))
}

function Invoke-RegionBuild {
    param(
        [string]$Id,
        [string]$Staged,
        [object[]]$Neighbors,
        [double[]]$Offset,
        [System.Collections.Generic.List[object]]$Labels,
        [switch]$Anchor
    )
    $region = "$Name/regions/$Id"
    $build = Join-Path $namespaceOutput "modelsrc/regions/$Id"
    $source = Join-Path $build 'source'
    $manifest = Get-Content -LiteralPath (Join-Path $build 'manifest.json') -Raw | ConvertFrom-Json
    if (!$manifest.models.Count) { throw "No models were generated for region $id." }
    $previewAssets = @()
    if ($PreviewModel) {
        $previewPattern = "/models/$([regex]::Escape($PreviewModel))/"
        $previewAssets = @($manifest.scenery.models | Where-Object {
                $_.model -ceq $PreviewModel -or $_.model -cmatch $previewPattern
            })
        if (!$previewAssets) { throw "Model $PreviewModel is unavailable in region $id." }
    }
    $installedScenery = @()
    if ($manifest.scenery) {
        $placed = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($placement in $manifest.scenery.placements) { [void]$placed.Add($placement.model) }
        foreach ($asset in $previewAssets) { [void]$placed.Add($asset.model) }
        $installedScenery = @($manifest.scenery.models | Where-Object { $placed.Contains($_.model) })
    }
    foreach ($asset in $previewAssets) {
        if (!$asset.materialCatalog) { continue }
        $catalogPath = Join-Path $namespaceOutput $asset.materialCatalog
        $catalog = Get-Content -LiteralPath $catalogPath -Raw | ConvertFrom-Json -AsHashtable
        foreach ($relativePath in $asset.materials) {
            $vmt = Join-Path $namespaceOutput $relativePath
            $materialId = [IO.Path]::GetFileNameWithoutExtension($vmt)
            $definition = $catalog[$materialId]
            if (!$definition) { throw "Missing preview material definition: $relativePath" }
            [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($vmt))
            if (![IO.File]::Exists($vmt) -or [IO.File]::ReadAllText($vmt) -cne $definition) {
                [IO.File]::WriteAllText($vmt, $definition)
            }
        }
    }
    $models = @($manifest.models) + $installedScenery
    $materials = "materials/models/garryscape/$region"
    $terrainMaterials = @(
        foreach ($index in $manifest.materialIds) {
            "$materials/$index.vmt"
            if ($manifest.materials -and $manifest.materials[$index].water) { "$materials/${index}_stock.vmt" }
        }
    )
    $sceneryTextures = @($installedScenery.textures | Sort-Object -Unique)
    $sceneryMaterials = @($installedScenery.materials | Sort-Object -Unique)
    $requiredShaders = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $shaderPattern = '(?im)^\s*"\$(?:vertexshader|pixshader)"\s+"(garryscape_[a-z0-9_]+)"'
    foreach ($relative in $terrainMaterials + $sceneryMaterials) {
        $definition = [IO.File]::ReadAllText((Join-Path $namespaceOutput $relative))
        foreach ($reference in [regex]::Matches($definition, $shaderPattern)) {
            [void]$requiredShaders.Add($reference.Groups[1].Value)
        }
    }
    $shaderFiles = @()
    if ($requiredShaders.Count) {
        if (!$IsWindows) { throw 'Compiling custom shaders requires Windows D3DCompile.' }
        $shaderDirectory = Join-Path $namespaceOutput 'shaders/fxc'
        [void][IO.Directory]::CreateDirectory($shaderDirectory)
        $shaderRoot = Join-Path $PSScriptRoot 'shadersrc'
        $namespaceShaders = Join-Path $shaderRoot $Name
        $defaultShaders = Join-Path $shaderRoot '2009scape'
        $helperSource = Join-Path $PSScriptRoot 'tools/hlsl_compile.rs'
        $helperDirectory = Join-Path $Output 'tools'
        [void][IO.Directory]::CreateDirectory($helperDirectory)
        $shaderLock = Lock-ModelLibrary (Join-Path $helperDirectory 'compile.lock')
        try {
            $helper = Join-Path $helperDirectory 'hlsl_compile.exe'
            $helperModified = (Get-Item -LiteralPath $helperSource).LastWriteTimeUtc
            foreach ($nameOfShader in ($requiredShaders | Sort-Object)) {
                if ($nameOfShader -cnotmatch '^garryscape_(?<source>[a-z0-9_]+)_(?<stage>vs|ps)30$') {
                    throw "Unsupported custom shader reference: $nameOfShader"
                }
                $stage = $Matches.stage
                $file = "$($Matches.source)_$stage.hlsl"
                $hlsl = Join-Path $namespaceShaders $file
                if (![IO.File]::Exists($hlsl)) { $hlsl = Join-Path $defaultShaders $file }
                $shaderSource = [IO.Path]::GetDirectoryName($hlsl)
                $vcs = Join-Path $shaderDirectory "$nameOfShader.vcs"
                $shader = Get-Item -LiteralPath $vcs -ErrorAction SilentlyContinue
                if (!$shader -or $shader.LastWriteTimeUtc -lt (Get-Item -LiteralPath $hlsl).LastWriteTimeUtc -or
                    $shader.LastWriteTimeUtc -lt $helperModified) {
                    if (![IO.File]::Exists($helper) -or
                        (Get-Item -LiteralPath $helper).LastWriteTimeUtc -lt $helperModified) {
                        $rustc = Get-Command rustc -CommandType Application -TotalCount 1
                        Push-Location -LiteralPath $PSScriptRoot
                        try {
                            $helperFlags = @(
                                '--edition', '2024', '-D', 'warnings'
                                '-C', 'target-cpu=native', '-C', 'opt-level=3'
                                '-C', 'codegen-units=1', '-C', 'lto', '-C', 'panic=abort', '-C', 'strip=symbols'
                            )
                            & $rustc.Source @helperFlags $helperSource -o $helper
                            if ($LASTEXITCODE -ne 0) {
                                throw "Shader compiler helper build failed (exit $LASTEXITCODE)."
                            }
                        }
                        finally { Pop-Location }
                    }
                    & $helper $hlsl "${stage}_3_0" $shaderSource --vcs $vcs
                    if ($LASTEXITCODE -ne 0) { throw "Shader compilation failed for $hlsl." }
                }
                $shaderFiles += $vcs
            }
        }
        finally { $shaderLock.Dispose() }
    }
    $required = '.mdl', '.vvd', '.dx90.vtx'
    $suffixes = $required + '.phy'
    $complete = Join-Path $build 'complete.json'
    $compiled = Join-Path $build 'compiled.json'
    $toolMarker = Join-Path $build 'compiled-tool.txt'
    $failurePattern = 'ERROR:|building single convex|2-dimensional geometry'
    $reusedModels = 0
    [IO.File]::Delete($compiled)
    foreach ($entry in $models) {
        $stem = Join-Path $namespaceOutput ($entry.model.Substring(0, $entry.model.Length - 4))
        $modelSource = if ($entry.source) { Join-Path $namespaceOutput $entry.source }
        else { Join-Path $source $entry.surfaceProp }
        $expected = if ($entry.solid) { $required + '.phy' } else { $required }
        $qc = Join-Path $modelSource 'model.qc'
        $assetMarker = Join-Path $namespaceOutput "modelsrc/.compiled/$($entry.model).sha256"
        $modelMaterials = if ($entry.source) { $entry.materials }
        elseif ($entry.materials) {
            foreach ($index in $entry.materials) {
                "$materials/$index.vmt"
                if ($manifest.materials[$index].water) { "$materials/${index}_stock.vmt" }
            }
        }
        else { $terrainMaterials }
        $assetSignature = Get-ModelCompileSignature -Qc $qc -Materials $modelMaterials -Solid $entry.solid
        if (!$Rebuild -and [IO.File]::Exists($assetMarker) -and
            $assetSignature -ceq [IO.File]::ReadAllText($assetMarker).Trim()) {
            $missing = foreach ($suffix in $expected) {
                $asset = Get-Item -LiteralPath "$stem$suffix" -ErrorAction SilentlyContinue
                if (!$asset -or $asset.PSIsContainer -or !$asset.Length) { "$stem$suffix" }
            }
            if (!$missing) {
                $reusedModels++
                continue
            }
        }
        if ([IO.File]::Exists($assetMarker)) { [IO.File]::Delete($assetMarker) }
        $log = Join-Path $modelSource 'compile.log'
        "Compiling $qc"
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($stem))
        foreach ($suffix in $suffixes) { [IO.File]::Delete("$stem$suffix") }
        if (!('Garryscape.StudioMdlLog' -as [type])) {
            Add-Type -Path (Join-Path $PSScriptRoot 'tools/StudioMdlLog.cs')
        }
        [string[]]$arguments = @('-game', $namespaceOutput) + $compilerFlags + $qc
        $exitCode = [Garryscape.StudioMdlLog]::Run($StudioMdl, $modelSource, $log, $arguments)
        if ($exitCode -ne 0) {
            throw "Compilation failed (exit $exitCode). Inputs and log retained at $modelSource"
        }
        foreach ($suffix in $expected) {
            $asset = Get-Item -LiteralPath "$stem$suffix" -ErrorAction SilentlyContinue
            if (!$asset -or $asset.PSIsContainer -or !$asset.Length) {
                throw "StudioMDL did not produce $stem$suffix. See $log."
            }
        }
        if (Select-String -LiteralPath $log -Pattern $failurePattern -Quiet) {
            throw "StudioMDL reported errors. See $log."
        }
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($assetMarker))
        [IO.File]::WriteAllText($assetMarker, "$assetSignature`n")
    }
    if ($reusedModels) { "Reused $reusedModels compiled Source models." }
    $maxPhysicsBytes = 800000
    $terrainPhysicsBytes = [long]0
    $terrainModelPaths = @($manifest.models.model)
    $regionModelPrefix = "models/garryscape/$region/"
    foreach ($entry in $models) {
        if (!$entry.solid -or
            ($entry.source -and $entry.model.StartsWith($regionModelPrefix, [StringComparison]::Ordinal))) {
            continue
        }
        $stem = Join-Path $namespaceOutput ($entry.model.Substring(0, $entry.model.Length - 4))
        $physicsBytes = (Get-Item -LiteralPath "$stem.phy").Length
        if ($entry.model -cin $terrainModelPaths) {
            $terrainPhysicsBytes += $physicsBytes
        }
        elseif ($physicsBytes -gt $maxPhysicsBytes) {
            throw ("Model $($entry.model) exceeds the collision PHY budget: " +
                "$physicsBytes bytes (limit $maxPhysicsBytes). Outputs retained at $namespaceOutput.")
        }
    }
    if ($terrainPhysicsBytes -gt $maxPhysicsBytes) {
        Write-Warning ('Combined terrain collision exceeds the PHY budget: ' +
            "$terrainPhysicsBytes bytes (limit $maxPhysicsBytes).")
    }

    [IO.File]::Copy($complete, $compiled, $true)
    [IO.File]::WriteAllText($toolMarker, "$toolSignature`n")
    if ($reusedModels -eq $models.Count) { 'Using compiled Source model.' }

    if ($manifest.scenery) { $manifest.scenery.models = $installedScenery }
    foreach ($entry in $models) {
        $stem = $entry.model.Substring(0, $entry.model.Length - 4)
        $shipped = if ($entry.solid) { $suffixes } else { $suffixes -ne '.phy' }
        foreach ($suffix in $shipped) {
            $file = Join-Path $namespaceOutput "$stem$suffix"
            if ([IO.File]::Exists($file)) {
                Copy-Asset $file (Join-Path $staged "$stem$suffix")
            }
        }
    }
    $textures = "materials/garryscape/$Name"
    foreach ($texture in $manifest.sourceTextures) {
        $textureFile = "$textures/$texture.vtf"
        Copy-Asset (Join-Path $namespaceOutput $textureFile) (Join-Path $staged $textureFile)
    }
    if ($requiredShaders.Contains('garryscape_water_ps30')) {
        $noise = "$textures/_water_noise.vtf"
        Copy-Asset (Join-Path $namespaceOutput $noise) (Join-Path $staged $noise)
    }
    foreach ($shaderFile in $shaderFiles) {
        Copy-Asset $shaderFile (Join-Path $staged "shaders/fxc/$([IO.Path]::GetFileName($shaderFile))")
    }
    if (!$terrainMaterials.Count) { throw "No VMTs were generated for region $id." }
    foreach ($vmt in $terrainMaterials) {
        Copy-Asset (Join-Path $namespaceOutput $vmt) (Join-Path $staged $vmt)
    }

    foreach ($texture in $sceneryTextures) {
        if ($texture -cin $manifest.sourceTextures) { continue }
        $textureFile = "$textures/$texture.vtf"
        Copy-Asset (Join-Path $namespaceOutput $textureFile) (Join-Path $staged $textureFile)
    }
    foreach ($vmt in $sceneryMaterials) {
        Copy-Asset (Join-Path $namespaceOutput $vmt) (Join-Path $staged $vmt)
    }

    if ($manifest.scenery -and $manifest.scenery.modelLabels) {
        foreach ($label in $manifest.scenery.modelLabels) {
            $pos = $label[1]
            $translated = @(($pos[0] + $Offset[0]), ($pos[1] + $Offset[1]), $pos[2])
            $Labels.Add(@($label[0], $translated, $label[2]))
        }
        $manifest.scenery.PSObject.Properties.Remove('modelLabels')
    }
    if ($manifest.scenery) {
        $manifest.scenery.textures = $sceneryTextures
        $manifest.scenery.materials = $sceneryMaterials
    }
    if ($Anchor) {
        if ($PreviewModel) { $manifest | Add-Member -NotePropertyName previewModel -NotePropertyValue $PreviewModel }
        if ($Neighbors.Count) { $manifest | Add-Member -NotePropertyName neighbors -NotePropertyValue $Neighbors }
        $previewManifest = Join-Path $Staged 'data/garryscape/terrain_preview.json'
    }
    else {
        $previewManifest = Join-Path $Staged "data/garryscape/regions/$Id.json"
    }
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($previewManifest))
    [IO.File]::WriteAllText($previewManifest, ($manifest | ConvertTo-Json -Depth 20))
}

if ($Help -or !$PSBoundParameters.Count) {
    @'
Usage: ./convert.ps1 regions X Y [options]
  -Cache PATH       Native 2009Scape cache (default: $env:USERPROFILE/2009scape/cache/runescape)
  -XteaKeys PATH    2009Scape or OpenRS2 JSON key file (default: search near the cache)
  -WorldConfig PATH 2009Scape server configs directory for NPCs, items and music zones
  -ClientJar PATH   Installed 2009Scape client JAR used to render cache audio with Java 11+
  -Scale NUMBER     Model scale (0.68-0.8, default: 0.68)
  -MaxTriangles N   Maximum triangles per DMX body (2400-10316, default: 10316)
  -Name NAME        Namespace (default: 2009scape; empty string uses 530)
  -Output PATH      Build and preview directory (default: output beside this script)
  -StudioMdl PATH   GMod's bin/win64/studiomdl.exe
  -Addon PATH       Compiled model and material destination
  -PreviewModel ID  Spawn a single installed scenery model on the garryscape map
  -Distance N       Include N surrounding rings of regions (default: 0). Oversized installs stream terrain.
  -PreviewOnly      Export DMX, QC, materials and a Blender launcher without compiling or installing
  -TerrainOnly      Export terrain and visible water without scenery or Waterleveler volumes
  -SkipCollision    Export terrain and scenery without physics or movement volumes
  -Rebuild          Regenerate converted assets
Region coordinates are required.
'@
    exit 0
}

$sharedLock = $null
try {
    if ($Kind -cne 'regions') { throw 'Only regions are implemented.' }
    if ($X -notmatch '^[0-9]{1,3}$' -or $Y -notmatch '^[0-9]{1,3}$') {
        throw 'Specify the region: ./convert.ps1 regions 50 50'
    }
    if ([int]$X -gt 255 -or [int]$Y -gt 255) { throw 'Region coordinates must be 0..255.' }
    $X = [int]$X
    $Y = [int]$Y
    if (![double]::IsFinite($Scale) -or $Scale -lt 0.68 -or $Scale -gt 0.8) {
        throw 'Scale must be from 0.68 to 0.8 inclusive.'
    }
    $radius = 0
    if (![int]::TryParse($Distance, [ref]$radius) -or $radius -lt 0 -or $radius -gt 255) {
        throw 'Distance must be an integer from 0 to 255.'
    }
    if ($radius -gt 0 -and $PreviewModel) { throw '-PreviewModel requires -Distance 0.' }
    if ($TerrainOnly -and $PreviewModel) { throw '-TerrainOnly cannot be used with -PreviewModel.' }
    # The compiled preview map has walls at +/-16352 Source units.
    $regionSize = 4096 * $Scale
    if (!$PreviewOnly -and !$TerrainOnly -and ($radius + 0.5) * $regionSize -ge 16352) {
        Write-Warning 'The requested region grid exceeds the Garryscape map bounds. Enabling terrain-only streaming.'
        $TerrainOnly = $true
    }
    $triangleLimit = 0
    if (![int]::TryParse($MaxTriangles, [ref]$triangleLimit) -or $triangleLimit -lt 2400 -or $triangleLimit -gt 10316) {
        throw 'Max triangles must be an integer from 2400 to 10316.'
    }
    if (!$Name) { $Name = '530' }
    if ($Name -cnotmatch '^[a-z0-9_-]+$') {
        throw 'Namespace must use lowercase letters, digits, hyphens or underscores.'
    }
    if (!$PSBoundParameters.ContainsKey('Cache') -and $env:USERPROFILE) {
        $Cache = Join-Path $env:USERPROFILE '2009scape/cache/runescape'
    }
    if (!$Cache) { throw 'Set USERPROFILE or pass -Cache PATH.' }
    $Cache = Get-FullPath $Cache
    $Output = Get-FullPath $Output
    $cacheFiles = @(
        'main_file_cache.dat2'
        'main_file_cache.dat2.dat'
        'LIVE/main_file_cache.dat2'
        'LIVE/main_file_cache.dat2.dat'
    )
    if (!($cacheFiles | Where-Object { Test-Path -LiteralPath (Join-Path $Cache $_) -PathType Leaf })) {
        throw "2009Scape cache not found in $Cache. Supply your revision-530 cache with -Cache."
    }
    if (!$PreviewOnly) {
        $StudioMdl = Get-FullPath $StudioMdl
        if (!(Test-Path -LiteralPath $StudioMdl -PathType Leaf)) {
            throw "StudioMDL not found at $StudioMdl. Use -PreviewOnly to export without it."
        }
    }
    $cargo = Get-Command cargo -CommandType Application -TotalCount 1 -ErrorAction SilentlyContinue
    if (!$cargo) { throw 'Nightly Rust/Cargo is required. Install it from https://rustup.rs.' }
    [void][IO.Directory]::CreateDirectory($Output)

    $flagName = 'RUSTFLAGS'
    $separator = ' '
    if (Test-Path Env:CARGO_ENCODED_RUSTFLAGS) {
        $flagName = 'CARGO_ENCODED_RUSTFLAGS'
        $separator = [string][char]31
    }
    $previousFlags = [Environment]::GetEnvironmentVariable($flagName)
    Push-Location -LiteralPath $PSScriptRoot
    try {
        $flags = if ($previousFlags) { "$previousFlags$separator-Ctarget-cpu=native" } else { '-Ctarget-cpu=native' }
        [Environment]::SetEnvironmentVariable($flagName, $flags)
        & $cargo.Source build --locked --release --manifest-path (Join-Path $PSScriptRoot 'converter/Cargo.toml')
        if ($LASTEXITCODE -ne 0) { throw "Cargo build failed (exit $LASTEXITCODE)." }
    }
    finally {
        [Environment]::SetEnvironmentVariable($flagName, $previousFlags)
        Pop-Location
    }

    $cli = Join-Path $PSScriptRoot 'converter/target/release/garryscape-convert'
    if ($IsWindows) { $cli += '.exe' }
    $scaleArg = $Scale.ToString([Globalization.CultureInfo]::InvariantCulture)
    $converterArgs = @(
        'regions', $X, $Y
        '--cache', $Cache
        '--scale', $scaleArg
        '--max-triangles', $triangleLimit
        '--name', $Name
        '--output', $Output
    )
    if ($radius) { $converterArgs += @('--distance', $radius) }
    if ($TerrainOnly) { $converterArgs += '--terrain-only' }
    if ($XteaKeys) { $converterArgs += @('--xtea-keys', (Get-FullPath $XteaKeys)) }
    if (!$TerrainOnly -and !$PreviewModel) {
        if (!$WorldConfig -and $env:USERPROFILE -and $Name -in '2009scape', '530') {
            $defaultWorld = Join-Path $env:USERPROFILE '2009scape/singleplayer/game/data/configs'
            if (Test-Path -LiteralPath $defaultWorld -PathType Container) { $WorldConfig = $defaultWorld }
        }
        if ($WorldConfig) { $converterArgs += @('--world-config', (Get-FullPath $WorldConfig)) }
        if (!$ClientJar -and $env:USERPROFILE) {
            $ClientJar = Join-Path $env:USERPROFILE '2009scape/2009scape.jar'
            if (!(Test-Path -LiteralPath $ClientJar -PathType Leaf)) {
                $ClientJar = Join-Path $env:USERPROFILE '2009scape/singleplayer/game/client.jar'
            }
        }
        if ($ClientJar) { $ClientJar = Get-FullPath $ClientJar }
    }
    if ($SkipCollision) { $converterArgs += '--skip-collision' }
    if ($PreviewModel) { $converterArgs += @('--preview-model', $PreviewModel) }
    if ($Rebuild) { $converterArgs += '--rebuild' }
    $namespaceOutput = Join-Path $Output $Name
    [void][IO.Directory]::CreateDirectory($namespaceOutput)
    $sharedLock = Lock-ModelLibrary (Join-Path $namespaceOutput 'compile.lock')
    & $cli @converterArgs
    if ($LASTEXITCODE -ne 0) { throw "Conversion failed (exit $LASTEXITCODE)." }

    $id = "${X}_${Y}"
    $build = Join-Path $namespaceOutput "modelsrc/regions/$id"
    $previewRegions = @(@{ id = $id; offset = @(0, 0) })
    $previewIndex = Join-Path $build 'preview_regions.json'
    if (Test-Path -LiteralPath $previewIndex) {
        $previewRegions = @(Get-Content -LiteralPath $previewIndex -Raw | ConvertFrom-Json)
    }
    if (!$previewRegions.Count -and !$TerrainOnly) { exit 0 }

    if ($PreviewOnly) {
        "Preview ready: $(Join-Path $build 'open_in_blender.py')"
        exit 0
    }

    if (!$Addon) { throw 'Addon destination must not be empty.' }
    if ($Addon -match '(^|[/\\])\.{1,2}[/\\]*$') { throw 'Unsafe addon destination.' }
    $Addon = [IO.Path]::TrimEndingDirectorySeparator((Get-FullPath $Addon))
    if ($Addon -eq [IO.Path]::GetPathRoot($Addon)) { throw 'Unsafe addon destination.' }
    $existing = Get-Item -LiteralPath $Addon -Force -ErrorAction SilentlyContinue
    if ($existing -and ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Addon destination must not be a symbolic link or junction.'
    }
    $canonicalAddon = Resolve-LinkedPath $Addon
    foreach ($protected in $PSScriptRoot, $Output, $Cache) {
        $canonicalProtected = Resolve-LinkedPath $protected
        $separator = [IO.Path]::DirectorySeparatorChar
        $addonPrefix = $canonicalAddon.TrimEnd($separator) + $separator
        $protectedPrefix = $canonicalProtected.TrimEnd($separator) + $separator
        $comparison = if ($IsWindows) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
        $overlap = $protectedPrefix.StartsWith($addonPrefix, $comparison) -or
        $addonPrefix.StartsWith($protectedPrefix, $comparison)
        if ($overlap) {
            throw "Addon destination would delete source, build or cache files: $Addon"
        }
    }

    "Addon destination: $Addon"
    $parent = [IO.Path]::GetDirectoryName($Addon)
    [void][IO.Directory]::CreateDirectory($parent)
    $staged = Join-Path $parent ".garryscape-install.$([guid]::NewGuid())"
    try {
        $labels = [System.Collections.Generic.List[object]]::new()
        $neighbors = @($previewRegions | Where-Object { $_.id -cne $id })
        $compilerFlags = '-fastbuild', '-verbose'
        $compileInputHashes = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)
        $gameInfo = Join-Path $namespaceOutput 'gameinfo.txt'
        $gameInfoContent = @'
"GameInfo"
{
"game" "Garryscape asset build"
"FileSystem"
{
"SteamAppId" "4000"
"SearchPaths"
{
"game" "|gameinfo_path|."
}
}
}
'@
        $gameInfoBytes = [Text.Encoding]::UTF8.GetBytes($gameInfoContent)
        $gameInfoHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($gameInfoBytes))
        $toolSignature = "$((Get-FileHash -LiteralPath $StudioMdl).Hash) $gameInfoHash $($compilerFlags -join ' ')"
        $previousGameInfo = $null
        if ([IO.File]::Exists($gameInfo)) { $previousGameInfo = [IO.File]::ReadAllBytes($gameInfo) }
        try {
            [IO.File]::WriteAllText($gameInfo, $gameInfoContent)
            foreach ($entry in $previewRegions) {
                $isAnchor = $entry.id -ceq $id
                Invoke-RegionBuild -Id $entry.id -Staged $staged -Offset $entry.offset `
                    -Labels $labels -Neighbors $neighbors -Anchor:$isAnchor
            }
        }
        finally {
            if ($null -eq $previousGameInfo) { [IO.File]::Delete($gameInfo) }
            else { [IO.File]::WriteAllBytes($gameInfo, $previousGameInfo) }
        }
        if ($neighbors.Count -eq $previewRegions.Count) {
            $manifest = Get-Content -LiteralPath (Join-Path $build 'manifest.json') -Raw | ConvertFrom-Json
            $manifest | Add-Member -NotePropertyName neighbors -NotePropertyValue $neighbors
            $manifest | Add-Member -NotePropertyName terrainOnly -NotePropertyValue ([bool]$TerrainOnly)
            $manifest | Add-Member -NotePropertyName skipCollision -NotePropertyValue ([bool]$SkipCollision)
            $manifest | Add-Member -NotePropertyName regionSize -NotePropertyValue $regionSize
            $previewManifest = Join-Path $staged 'data/garryscape/terrain_preview.json'
            [IO.File]::WriteAllText($previewManifest, ($manifest | ConvertTo-Json -Depth 20))
        }
        if ($labels.Count) {
            $labelFile = Join-Path $staged 'data/garryscape/model_labels.json'
            $labelJson = ConvertTo-Json -InputObject $labels.ToArray() -Depth 4 -Compress
            [IO.File]::WriteAllText($labelFile, $labelJson)
        }
        if (!$TerrainOnly -and !$PreviewModel) {
            Install-RegionAudio -Staged $staged -NamespaceOutput $namespaceOutput
        }

        Copy-Asset (Join-Path $PSScriptRoot 'LICENSE') (Join-Path $staged 'LICENSE')
        $luaFiles = @(
            'lua/autorun/client/garryscape_water_fog.lua'
            'lua/autorun/client/garryscape_skybox.lua'
            'lua/autorun/client/garryscape_audio.lua'
            'lua/autorun/server/garryscape_preview.lua'
            'lua/autorun/garryscape_terrain_protection.lua'
        )
        foreach ($lua in $luaFiles) {
            Copy-Asset (Join-Path $PSScriptRoot "addons/garryscape/$lua") (Join-Path $staged $lua)
        }
        $previous = $null
        if ([IO.Directory]::Exists($Addon)) {
            $previous = Join-Path $parent "garryscape-previous-$([guid]::NewGuid())"
            [IO.Directory]::Move($Addon, $previous)
        }
        try {
            [IO.Directory]::Move($staged, $Addon)
        }
        catch {
            if ($previous) { [IO.Directory]::Move($previous, $Addon) }
            throw
        }
        if ($previous) {
            if ($IsWindows -and [Environment]::UserInteractive) {
                try {
                    [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteDirectory(
                        $previous,
                        [Microsoft.VisualBasic.FileIO.UIOption]::OnlyErrorDialogs,
                        [Microsoft.VisualBasic.FileIO.RecycleOption]::SendToRecycleBin,
                        [Microsoft.VisualBasic.FileIO.UICancelOption]::ThrowException
                    )
                    'Moved the previous addon to the Recycle Bin.'
                }
                catch {
                    Write-Warning "Could not recycle the previous addon. Backup retained at $previous."
                }
            }
            else {
                "Saved previous addon at $previous"
            }
        }
    }
    finally {
        if ([IO.Directory]::Exists($staged)) { Remove-Item -LiteralPath $staged -Recurse -Force }
    }
    "Installed compiled region and preview Lua in $Addon"
    'Sources, the Blender launcher and compile.log remain in the output directory.'
}
catch {
    [Console]::Error.WriteLine("ERROR: $($_.Exception.Message)")
    exit 1
}
finally {
    if ($sharedLock) { $sharedLock.Dispose() }
}
