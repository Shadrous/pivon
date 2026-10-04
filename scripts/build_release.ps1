<#
.SYNOPSIS
    Build a validated, allowlisted Piertanova Windows release bundle.
.DESCRIPTION
    Builds the Rust CLI and Flutter Windows GUI, then assembles only the
    application binaries, declared runtime libraries, Flutter assets, startup
    helpers and sanitized package configuration. Model files are first-run
    prerequisites and are never copied from the developer data directory.
#>

[CmdletBinding()]
param(
    [string]$Version = '0.5.0',
    [string]$OutputDir = 'dist',
    [string]$SearxngSourcePath = '',
    [string]$SearxngVenvPath = '',
    [switch]$SkipRust = $false,
    [switch]$SkipFlutter = $false,
    [switch]$CreateZip = $true
)

$ErrorActionPreference = 'Stop'

function Assert-ReleaseVersion {
    param([string]$Value)
    if ($Value -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z') {
        throw "Version must contain exactly three numeric components (for example, 0.5.0): '$Value'"
    }
}

function Resolve-ReleaseRelativePath {
    param(
        [string]$BasePath,
        [string]$RelativePath,
        [string]$Label
    )
    if ([string]::IsNullOrWhiteSpace($RelativePath)) {
        throw "$Label must not be empty."
    }
    if ([System.IO.Path]::IsPathRooted($RelativePath) -or $RelativePath -match '^[A-Za-z]:') {
        throw "$Label must be a relative path beneath the project root: '$RelativePath'"
    }

    $normalized = $RelativePath.Replace('/', '\')
    $segments = $normalized.Split([char]'\')
    foreach ($segment in $segments) {
        if ([string]::IsNullOrWhiteSpace($segment) -or $segment -in @('.', '..') -or $segment -match '[:<>"|?*]') {
            throw "$Label contains an empty, traversal, or invalid path segment: '$RelativePath'"
        }
    }

    $combined = [System.IO.Path]::GetFullPath((Join-Path $BasePath $normalized))
    $resolved = Resolve-ReleasePhysicalPath -Path $combined
    Assert-ReleaseContainedPath -ChildPath $resolved -ParentPath $BasePath -Label $Label
    return $combined
}

function Resolve-ReleasePhysicalPath {
    param([string]$Path)
    $fullPath = [System.IO.Path]::GetFullPath($Path)
    $existingProbe = $fullPath
    while (Test-Path -LiteralPath $existingProbe) {
        $existingItem = Get-Item -LiteralPath $existingProbe -Force
        if (($existingItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Resolved path contains a reparse point and is not safe for release output or cleanup: '$existingProbe'"
        }
        $nextProbe = [System.IO.Path]::GetDirectoryName($existingProbe)
        if ([string]::IsNullOrEmpty($nextProbe) -or $nextProbe -ceq $existingProbe) { break }
        $existingProbe = $nextProbe
    }
    $probe = $fullPath
    $tail = New-Object 'System.Collections.Generic.List[string]'
    while (-not (Test-Path -LiteralPath $probe)) {
        $name = [System.IO.Path]::GetFileName($probe)
        $parent = [System.IO.Path]::GetDirectoryName($probe)
        if ([string]::IsNullOrEmpty($name) -or [string]::IsNullOrEmpty($parent) -or $parent -ceq $probe) {
            throw "Could not resolve a safe existing parent for '$Path'."
        }
        $tail.Add($name)
        $probe = $parent
    }
    $resolvedParent = (Resolve-Path -LiteralPath $probe -ErrorAction Stop).ProviderPath
    for ($index = $tail.Count - 1; $index -ge 0; $index--) {
        $resolvedParent = Join-Path $resolvedParent $tail[$index]
    }
    return [System.IO.Path]::GetFullPath($resolvedParent)
}

function Assert-ReleaseContainedPath {
    param(
        [string]$ChildPath,
        [string]$ParentPath,
        [string]$Label,
        [switch]$AllowEqual
    )
    $child = [System.IO.Path]::GetFullPath($ChildPath).TrimEnd('\')
    $parent = [System.IO.Path]::GetFullPath($ParentPath).TrimEnd('\')
    if ($AllowEqual -and [string]::Equals($child, $parent, [System.StringComparison]::OrdinalIgnoreCase)) {
        return
    }
    $prefix = $parent + '\'
    if (-not $child.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "$Label resolves outside its allowed parent. Resolved path: '$child'"
    }
}

function Assert-NoReparsePoints {
    param([string]$DirectoryPath, [string]$Label)
    $entries = @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -Force)
    foreach ($entry in $entries) {
        if (($entry.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "$Label contains a reparse point and cannot be copied safely: '$($entry.FullName)'"
        }
    }
}

function Assert-RequiredLeaf {
    param([string]$Path, [string]$Label)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Required release input is missing ($Label): $Path"
    }
    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Required release input is a reparse point: '$Path'"
    }
}

function Copy-RequiredReleaseFile {
    param([string]$Source, [string]$DestinationDirectory, [string]$Label)
    Assert-RequiredLeaf -Path $Source -Label $Label
    Copy-Item -LiteralPath $Source -Destination $DestinationDirectory -Force -ErrorAction Stop
}

Assert-ReleaseVersion -Value $Version

$scriptDirectory = Split-Path -Parent $MyInvocation.MyCommand.Path
$projectRoot = (Resolve-Path -LiteralPath (Join-Path $scriptDirectory '..')).ProviderPath
$physicalProjectRoot = Resolve-ReleasePhysicalPath -Path $projectRoot
$outputRoot = Resolve-ReleaseRelativePath -BasePath $physicalProjectRoot -RelativePath $OutputDir -Label 'OutputDir'
$outputSegments = $OutputDir.Replace('/', '\').Split([char]'\')
if ($outputSegments[0].ToLowerInvariant() -in @('data', 'bin', 'rust', 'flutter', '.git', 'windows', 'scripts')) {
    throw "OutputDir cannot be placed under a protected project directory: '$OutputDir'"
}

$bundleName = "Piertanova-v$Version-win-x64"
$bundlePath = Join-Path $outputRoot $bundleName
$bundlePhysical = Resolve-ReleasePhysicalPath -Path $bundlePath
Assert-ReleaseContainedPath -ChildPath $bundlePhysical -ParentPath $outputRoot -Label 'Bundle output'
$bundleZipPath = Join-Path $outputRoot "$bundleName.zip"
$zipPhysical = Resolve-ReleasePhysicalPath -Path $bundleZipPath
Assert-ReleaseContainedPath -ChildPath $zipPhysical -ParentPath $outputRoot -Label 'ZIP output'
$zipOwnershipPath = "$bundleZipPath.piertanova"

$templatePath = Join-Path $physicalProjectRoot 'windows\packaging\default.toml'
Assert-RequiredLeaf -Path $templatePath -Label 'sanitized default configuration template'
$searxngPreparePath = Join-Path $physicalProjectRoot 'scripts\prepare_searxng_runtime.ps1'
$searxngLockPath = Join-Path $physicalProjectRoot 'scripts\searxng_runtime.lock.json'
$searxngRunnerPath = Join-Path $physicalProjectRoot 'scripts\searxng_run_server.py'
$searxngSettingsTemplatePath = Join-Path $physicalProjectRoot 'scripts\searxng_settings_template.yml'
Assert-RequiredLeaf -Path $searxngPreparePath -Label 'SearXNG portable runtime assembler'
Assert-RequiredLeaf -Path $searxngLockPath -Label 'pinned SearXNG/Python runtime lock'
Assert-RequiredLeaf -Path $searxngRunnerPath -Label 'managed SearXNG launcher source'
Assert-RequiredLeaf -Path $searxngSettingsTemplatePath -Label 'safe per-user SearXNG settings template'
if ([string]::IsNullOrWhiteSpace($SearxngSourcePath)) { $SearxngSourcePath = Join-Path $physicalProjectRoot 'bin\searxng' }
if ([string]::IsNullOrWhiteSpace($SearxngVenvPath)) { $SearxngVenvPath = Join-Path $SearxngSourcePath '.venv' }
$startupScriptNames = @('install_service.ps1', 'uninstall_service.ps1', 'startup_contract.ps1')
foreach ($name in $startupScriptNames) {
    Assert-RequiredLeaf -Path (Join-Path $physicalProjectRoot "scripts\$name") -Label "startup script $name"
}
foreach ($name in @('prepare_searxng_runtime.ps1', 'searxng_runtime.lock.json', 'searxng_runtime_requirements.txt', 'searxng_run_server.py', 'searxng_settings_template.yml')) {
    Assert-RequiredLeaf -Path (Join-Path $physicalProjectRoot "scripts\$name") -Label "SearXNG packaging input $name"
}

$flutterReleaseDirectory = Join-Path $physicalProjectRoot 'flutter\build\windows\x64\runner\Release'
$appIconSource = Join-Path $physicalProjectRoot 'flutter\assets\icon\app_icon.png'
$appLicenseSource = Join-Path $physicalProjectRoot 'LICENSE-APACHE'
$rustReleaseDirectory = Join-Path $physicalProjectRoot 'rust\target\release'
$llamaSourceDirectory = Join-Path $physicalProjectRoot 'bin\llama'
$openMpLicenseSource = Join-Path $llamaSourceDirectory 'LICENSE-LLVM-OpenMP'
$requiredFlutterFiles = @(
    'piertanova.exe',
    'piertanova_api.dll',
    'flutter_windows.dll',
    'file_selector_windows_plugin.dll',
    'native_assets.json',
    'data\app.so',
    'data\icudtl.dat'
)
$requiredFlutterAssetFiles = @(
    'AssetManifest.bin',
    'FontManifest.json',
    'NativeAssetsManifest.json',
    'NOTICES.Z',
    'fonts\MaterialIcons-Regular.otf',
    'shaders\ink_sparkle.frag',
    'shaders\stretch_effect.frag'
)
$knownCpuBackendDllNames = @(
    'ggml-cpu-alderlake.dll',
    'ggml-cpu-cannonlake.dll',
    'ggml-cpu-cascadelake.dll',
    'ggml-cpu-cooperlake.dll',
    'ggml-cpu-haswell.dll',
    'ggml-cpu-icelake.dll',
    'ggml-cpu-ivybridge.dll',
    'ggml-cpu-piledriver.dll',
    'ggml-cpu-sandybridge.dll',
    'ggml-cpu-sapphirerapids.dll',
    'ggml-cpu-skylakex.dll',
    'ggml-cpu-sse42.dll',
    'ggml-cpu-x64.dll',
    'ggml-cpu-zen4.dll'
)
$requiredLlamaFiles = @(
    'llama-server.exe',
    'llama-server-impl.dll',
    'llama.dll',
    'llama-common.dll',
    'mtmd.dll',
    'ggml.dll',
    'ggml-base.dll',
    'ggml-cuda.dll',
    'ggml-rpc.dll',
    'ggml-cpu-x64.dll',
    'cudart64_13.dll',
    'cublas64_13.dll',
    'cublasLt64_13.dll',
    'libomp.dll'
)

if (-not $SkipRust -or -not $SkipFlutter) {
    Write-Host ' [Piertanova Pipeline] Generating Flutter Rust Bridge bindings...' -ForegroundColor Cyan
    Push-Location $physicalProjectRoot
    try {
        flutter_rust_bridge_codegen generate --config-file flutter_rust_bridge.yaml
        if ($LASTEXITCODE -ne 0) { throw "Flutter Rust Bridge code generation failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
} else {
    Write-Host ' [Piertanova Pipeline] Skipping code generation because both compile steps are skipped.' -ForegroundColor Yellow
}

if (-not $SkipRust) {
    Write-Host ' [Piertanova Pipeline] Compiling Rust release workspace...' -ForegroundColor Cyan
    Push-Location (Join-Path $physicalProjectRoot 'rust')
    try {
        cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "Rust cargo release build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
} else {
    Write-Host ' [Piertanova Pipeline] Skipping Rust build; existing CLI output will be validated.' -ForegroundColor Yellow
}

if (-not $SkipFlutter) {
    Write-Host ' [Piertanova Pipeline] Compiling Flutter Windows release build...' -ForegroundColor Cyan
    Push-Location (Join-Path $physicalProjectRoot 'flutter')
    try {
        flutter build windows --release
        if ($LASTEXITCODE -ne 0) { throw "Flutter Windows release build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
} else {
    Write-Host ' [Piertanova Pipeline] Skipping Flutter build; existing GUI output will be validated.' -ForegroundColor Yellow
}

$rustCliPath = Join-Path $rustReleaseDirectory 'piertanova-cli.exe'
Assert-RequiredLeaf -Path $rustCliPath -Label 'Rust CLI executable'
foreach ($relative in $requiredFlutterFiles) {
    Assert-RequiredLeaf -Path (Join-Path $flutterReleaseDirectory $relative) -Label "Flutter release file $relative"
}
foreach ($relative in $requiredLlamaFiles) {
    Assert-RequiredLeaf -Path (Join-Path $llamaSourceDirectory $relative) -Label "llama.cpp runtime file $relative"
}
foreach ($name in $knownCpuBackendDllNames) {
    Assert-RequiredLeaf -Path (Join-Path $llamaSourceDirectory $name) -Label "approved llama.cpp CPU backend $name"
}
$flutterAssetSource = Join-Path $flutterReleaseDirectory 'data\flutter_assets'
if (-not (Test-Path -LiteralPath $flutterAssetSource -PathType Container)) {
    throw "Required Flutter asset directory is missing: $flutterAssetSource"
}
Assert-NoReparsePoints -DirectoryPath $flutterAssetSource -Label 'Flutter assets'
$approvedFlutterAssetSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
foreach ($relative in $requiredFlutterAssetFiles) { [void]$approvedFlutterAssetSet.Add($relative) }
foreach ($entry in @(Get-ChildItem -LiteralPath $flutterAssetSource -Recurse -Force)) {
    $relative = $entry.FullName.Substring($flutterAssetSource.Length + 1).Replace('/', '\')
    if ($entry.PSIsContainer) {
        if ($relative -notin @('fonts', 'shaders')) {
            throw "Flutter release contains an unapproved asset directory: '$relative'"
        }
    } elseif (-not $approvedFlutterAssetSet.Contains($relative)) {
        throw "Flutter release contains an unapproved asset file: '$relative'"
    }
}
foreach ($relative in $requiredFlutterAssetFiles) {
    Assert-RequiredLeaf -Path (Join-Path $flutterAssetSource $relative) -Label "Flutter asset $relative"
}
Assert-RequiredLeaf -Path $appIconSource -Label 'Windows package icon'
Assert-RequiredLeaf -Path $appLicenseSource -Label 'application license'
Assert-RequiredLeaf -Path $openMpLicenseSource -Label 'OpenMP runtime license'

$flutterApiDll = Join-Path $flutterReleaseDirectory 'piertanova_api.dll'
$targetApiDll = Join-Path $rustReleaseDirectory 'piertanova_api.dll'
Assert-RequiredLeaf -Path $targetApiDll -Label 'Rust release API DLL paired with CLI'
$flutterApiHash = (Get-FileHash -LiteralPath $flutterApiDll -Algorithm SHA256).Hash
$targetApiHash = (Get-FileHash -LiteralPath $targetApiDll -Algorithm SHA256).Hash
if ($flutterApiHash -cne $targetApiHash) {
    throw 'Flutter output API DLL does not match the Rust release API DLL. Rebuild both release outputs from the same source before packaging.'
}

if (Test-Path -LiteralPath $bundlePath) {
    if (-not (Test-Path -LiteralPath $bundlePath -PathType Container)) {
        throw "Existing release bundle path is not a directory: $bundlePath"
    }
    $markerPath = Join-Path $bundlePath 'PIERTANOVA_RELEASE_BUNDLE.txt'
    $expectedMarker = "Piertanova release bundle v$Version"
    if (-not (Test-Path -LiteralPath $markerPath -PathType Leaf) -or
        (Get-Content -LiteralPath $markerPath -Raw).Trim() -cne $expectedMarker) {
        throw "Refusing to remove an existing directory that is not a verified Piertanova release bundle: $bundlePath"
    }
}
$zipExists = Test-Path -LiteralPath $bundleZipPath -PathType Leaf
$zipMarkerValid = (Test-Path -LiteralPath $zipOwnershipPath -PathType Leaf) -and
    ((Get-Content -LiteralPath $zipOwnershipPath -Raw -ErrorAction SilentlyContinue).Trim() -ceq "Piertanova release ZIP v$Version")
if ($zipExists -and -not $zipMarkerValid) {
    throw "Refusing to overwrite an existing ZIP without its Piertanova ownership marker: $bundleZipPath"
}

if (-not (Test-Path -LiteralPath $outputRoot -PathType Container)) {
    New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
}
$resolvedOutputRoot = Resolve-ReleasePhysicalPath -Path $outputRoot
Assert-ReleaseContainedPath -ChildPath $resolvedOutputRoot -ParentPath $physicalProjectRoot -Label 'Resolved output directory'
$resolvedBundle = Resolve-ReleasePhysicalPath -Path $bundlePath
Assert-ReleaseContainedPath -ChildPath $resolvedBundle -ParentPath $resolvedOutputRoot -Label 'Resolved bundle cleanup target'
if (Test-Path -LiteralPath $bundlePath -PathType Container) {
    Remove-Item -LiteralPath $bundlePath -Recurse -Force -ErrorAction Stop
}
New-Item -ItemType Directory -Path $bundlePath -Force | Out-Null
Set-Content -LiteralPath (Join-Path $bundlePath 'PIERTANOVA_RELEASE_BUNDLE.txt') -Value "Piertanova release bundle v$Version" -Encoding UTF8

Write-Host ' [Piertanova Pipeline] Assembling allowlisted release files...' -ForegroundColor Cyan
foreach ($name in @('piertanova.exe', 'flutter_windows.dll', 'file_selector_windows_plugin.dll', 'native_assets.json')) {
    Copy-RequiredReleaseFile -Source (Join-Path $flutterReleaseDirectory $name) -DestinationDirectory $bundlePath -Label $name
}
Copy-RequiredReleaseFile -Source $flutterApiDll -DestinationDirectory $bundlePath -Label 'piertanova_api.dll'
Copy-RequiredReleaseFile -Source $rustCliPath -DestinationDirectory $bundlePath -Label 'piertanova-cli.exe'
Copy-RequiredReleaseFile -Source $appLicenseSource -DestinationDirectory $bundlePath -Label 'LICENSE-APACHE'

$destinationDataDirectory = Join-Path $bundlePath 'data'
New-Item -ItemType Directory -Path $destinationDataDirectory -Force | Out-Null
Copy-RequiredReleaseFile -Source (Join-Path $flutterReleaseDirectory 'data\app.so') -DestinationDirectory $destinationDataDirectory -Label 'Flutter release AOT library'
Copy-RequiredReleaseFile -Source (Join-Path $flutterReleaseDirectory 'data\icudtl.dat') -DestinationDirectory $destinationDataDirectory -Label 'Flutter ICU data'
$destinationAssets = Join-Path $destinationDataDirectory 'flutter_assets'
New-Item -ItemType Directory -Path $destinationAssets -Force | Out-Null
foreach ($relative in $requiredFlutterAssetFiles) {
    $destinationAssetPath = Join-Path $destinationAssets $relative
    $destinationAssetDirectory = Split-Path -Parent $destinationAssetPath
    if (-not (Test-Path -LiteralPath $destinationAssetDirectory -PathType Container)) {
        New-Item -ItemType Directory -Path $destinationAssetDirectory -Force | Out-Null
    }
    Copy-RequiredReleaseFile -Source (Join-Path $flutterAssetSource $relative) -DestinationDirectory $destinationAssetDirectory -Label "Flutter asset $relative"
}

$destinationConfigDirectory = Join-Path $bundlePath 'config'
New-Item -ItemType Directory -Path $destinationConfigDirectory -Force | Out-Null
Copy-RequiredReleaseFile -Source $templatePath -DestinationDirectory $destinationConfigDirectory -Label 'sanitized default configuration'

$destinationIconDirectory = Join-Path $bundlePath 'Assets'
New-Item -ItemType Directory -Path $destinationIconDirectory -Force | Out-Null
Copy-RequiredReleaseFile -Source $appIconSource -DestinationDirectory $destinationIconDirectory -Label 'Windows package icon'
Move-Item -LiteralPath (Join-Path $destinationIconDirectory 'app_icon.png') -Destination (Join-Path $destinationIconDirectory 'Piertanova.png') -Force -ErrorAction Stop

$destinationLlamaDirectory = Join-Path $bundlePath 'bin\llama'
New-Item -ItemType Directory -Path $destinationLlamaDirectory -Force | Out-Null
foreach ($relative in $requiredLlamaFiles) {
    Copy-RequiredReleaseFile -Source (Join-Path $llamaSourceDirectory $relative) -DestinationDirectory $destinationLlamaDirectory -Label $relative
}
Copy-RequiredReleaseFile -Source $openMpLicenseSource -DestinationDirectory $destinationLlamaDirectory -Label 'LICENSE-LLVM-OpenMP'
foreach ($name in $knownCpuBackendDllNames) {
    Copy-RequiredReleaseFile -Source (Join-Path $llamaSourceDirectory $name) -DestinationDirectory $destinationLlamaDirectory -Label $name
}

$destinationScriptsDirectory = Join-Path $bundlePath 'scripts'
New-Item -ItemType Directory -Path $destinationScriptsDirectory -Force | Out-Null
foreach ($name in $startupScriptNames) {
    Copy-RequiredReleaseFile -Source (Join-Path $physicalProjectRoot "scripts\$name") -DestinationDirectory $destinationScriptsDirectory -Label "startup script $name"
}

Write-Host ' [Piertanova Pipeline] Assembling pinned, relocatable SearXNG runtime...' -ForegroundColor Cyan
$destinationSearxngDirectory = Join-Path $bundlePath 'bin\searxng'
& $searxngPreparePath -SourceRoot $SearxngSourcePath -VenvRoot $SearxngVenvPath -OutputPath $destinationSearxngDirectory

$prerequisites = @(
    "Piertanova v$Version first-run prerequisites",
    '',
    'Inference model required for local chat:',
    '  gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf',
    '',
    'CPU embedding model required for RAG indexing and search:',
    '  nomic-embed-text-v2-moe.Q4_K_M.gguf',
    '',
    'Place both files in %LOCALAPPDATA%\Piertanova\data\models, or select their locations in Settings > Setup.',
    'The llama-server program and selected CUDA runtime libraries are bundled. A compatible NVIDIA display driver must be installed for GPU inference.',
    'A pinned SearXNG runtime is bundled and starts with Piertanova. Search requests require internet access and use the app-managed local instance by default.',
    'Configured MCP programs are optional and are not bundled.',
    'The release does not include developer configuration, local MCP commands, credentials, or runtime database/log contents.'
)
Set-Content -LiteralPath (Join-Path $bundlePath 'FIRST_RUN.txt') -Value $prerequisites -Encoding UTF8

$checksumsFile = Join-Path $bundlePath 'SHA256SUMS.txt'
$packagedFiles = @(Get-ChildItem -LiteralPath $bundlePath -Recurse -File | Where-Object { $_.FullName -cne $checksumsFile } | Sort-Object FullName)
$checksumLines = foreach ($file in $packagedFiles) {
    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $relative = $file.FullName.Substring($bundlePath.Length + 1).Replace('\', '/')
    "$hash  $relative"
}
Set-Content -LiteralPath $checksumsFile -Value $checksumLines -Encoding UTF8
$checksumManifestHash = (Get-FileHash -LiteralPath $checksumsFile -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host " [Piertanova Pipeline] SHA256SUMS.txt SHA-256 (pass as -ExpectedBundleManifestHash): $checksumManifestHash" -ForegroundColor Cyan

if ($CreateZip) {
    $tempZipName = ".${bundleName}.$([Guid]::NewGuid().ToString('N')).tmp.zip"
    $tempZipPath = Join-Path $resolvedOutputRoot $tempZipName
    $resolvedTempZip = Resolve-ReleasePhysicalPath -Path $tempZipPath
    Assert-ReleaseContainedPath -ChildPath $resolvedTempZip -ParentPath $resolvedOutputRoot -Label 'Temporary ZIP cleanup target'
    try {
        Compress-Archive -Path (Join-Path $bundlePath '*') -DestinationPath $tempZipPath -CompressionLevel Optimal -ErrorAction Stop
        if (Test-Path -LiteralPath $bundleZipPath) {
            $resolvedExistingZip = Resolve-ReleasePhysicalPath -Path $bundleZipPath
            Assert-ReleaseContainedPath -ChildPath $resolvedExistingZip -ParentPath $resolvedOutputRoot -Label 'Existing ZIP replacement target'
            if (-not (Test-Path -LiteralPath $zipOwnershipPath -PathType Leaf) -or
                (Get-Content -LiteralPath $zipOwnershipPath -Raw).Trim() -cne "Piertanova release ZIP v$Version") {
                throw "Refusing to overwrite an existing ZIP without its Piertanova ownership marker: $bundleZipPath"
            }
            Remove-Item -LiteralPath $bundleZipPath -Force -ErrorAction Stop
        }
        Move-Item -LiteralPath $tempZipPath -Destination $bundleZipPath -Force -ErrorAction Stop
        Set-Content -LiteralPath $zipOwnershipPath -Value "Piertanova release ZIP v$Version" -Encoding UTF8
    } finally {
        if (Test-Path -LiteralPath $tempZipPath -PathType Leaf) {
            $cleanupTarget = Resolve-ReleasePhysicalPath -Path $tempZipPath
            Assert-ReleaseContainedPath -ChildPath $cleanupTarget -ParentPath $resolvedOutputRoot -Label 'Temporary ZIP cleanup target'
            Remove-Item -LiteralPath $tempZipPath -Force -ErrorAction Stop
        }
    }
    Write-Host " [Piertanova Pipeline] Created portable ZIP: $bundleZipPath" -ForegroundColor Green
}

Write-Host " [SUCCESS] Release bundle assembled: $bundlePath" -ForegroundColor Green
Write-Host ' [Piertanova Pipeline] Model files remain first-run prerequisites; the bundle is not ready to chat until setup is complete.' -ForegroundColor Yellow
