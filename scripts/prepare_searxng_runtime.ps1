<#
.SYNOPSIS
    Assemble or stage the pinned, relocatable SearXNG Windows runtime.
.DESCRIPTION
    Copies only the tracked SearXNG application, locked wheels from its local
    virtual environment, and CPython 3.14.4 standard-library/runtime files.
    No virtual-environment launcher or path is copied into the result.
#>
[CmdletBinding(DefaultParameterSetName = 'Output')]
param(
    [string]$SourceRoot = '',
    [string]$VenvRoot = '',
    [Parameter(ParameterSetName = 'Output', Mandatory = $true)]
    [string]$OutputPath,
    [Parameter(ParameterSetName = 'StageDebug', Mandatory = $true)]
    [switch]$StageDebug
)

$ErrorActionPreference = 'Stop'
. (Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) 'packaging_helpers.ps1')

function Assert-File {
    param([string]$Path, [string]$Label)
    Assert-RequiredLeaf -Path $Path -Label $Label
}

function Assert-Directory {
    param([string]$Path, [string]$Label)
    if (-not (Test-Path -LiteralPath $Path -PathType Container)) { throw "Required SearXNG runtime directory is missing ($Label): $Path" }
    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "SearXNG runtime directory is a reparse point: $Path" }
}

function Get-ContainedPath {
    param([string]$Path, [string[]]$AllowedRoots, [string]$Label)
    $fullPath = [IO.Path]::GetFullPath($Path)
    $probe = $fullPath
    while (Test-Path -LiteralPath $probe) {
        $item = Get-Item -LiteralPath $probe -Force
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "$Label contains a reparse point: $probe" }
        $parent = [IO.Path]::GetDirectoryName($probe)
        if ([string]::IsNullOrEmpty($parent) -or $parent -ceq $probe) { break }
        $probe = $parent
    }

    foreach ($allowedRoot in $AllowedRoots) {
        $root = [IO.Path]::GetFullPath($allowedRoot).TrimEnd('\')
        if ([string]::Equals($fullPath.TrimEnd('\'), $root, [StringComparison]::OrdinalIgnoreCase) -or
            $fullPath.StartsWith(($root + '\'), [StringComparison]::OrdinalIgnoreCase)) {
            return $fullPath
        }
    }
    throw "$Label is outside the repository and temporary roots: $fullPath"
}

function Copy-FileToTree {
    param([string]$Source, [string]$DestinationRoot, [string]$RelativePath, [string]$Label)
    if (-not [IO.File]::Exists($Source)) { throw "Required SearXNG runtime input is missing ($Label): $Source" }
    if (([IO.File]::GetAttributes($Source) -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "SearXNG runtime input is a reparse point: $Source" }
    $destination = Join-Path $DestinationRoot ($RelativePath.Replace('/', '\'))
    $parent = Split-Path -Parent $destination
    [void][IO.Directory]::CreateDirectory($parent)
    [IO.File]::Copy($Source, $destination, $true)
}

function Copy-FilteredTree {
    param(
        [string]$SourceRoot,
        [string]$DestinationRoot,
        [string]$DestinationRelativeRoot,
        [string]$Label,
        [string[]]$ExcludedTopDirectories = @(),
        [string[]]$ExcludedFiles = @(),
        [switch]$ExcludePythonCaches
    )

    $sourceFull = [IO.Path]::GetFullPath($SourceRoot)
    $destinationParents = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in @(Get-ChildItem -LiteralPath $sourceFull -Force -Recurse)) {
        $relative = $entry.FullName.Substring($sourceFull.Length + 1)
        $parts = $relative.Split([char]'\')
        if (($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "$Label contains a reparse point: $($entry.FullName)" }
        if ($parts[0] -in $ExcludedTopDirectories) { continue }
        if ($ExcludePythonCaches -and ($relative -match '(^|\\)__pycache__(\\|$)' -or $relative -match '\.py[co]\z')) { continue }
        if ($entry.PSIsContainer) { continue }
        if ($entry.Name -in $ExcludedFiles -or $entry.Name -like '*.pth' -or $entry.Name -ieq 'direct_url.json') { continue }

        $relativeDestination = if ([string]::IsNullOrEmpty($DestinationRelativeRoot)) { $relative } else { Join-Path $DestinationRelativeRoot $relative }
        $destination = Join-Path $DestinationRoot $relativeDestination
        $parent = Split-Path -Parent $destination
        if ($destinationParents.Add($parent)) { [void][IO.Directory]::CreateDirectory($parent) }
        if ($entry.Name -ceq 'RECORD' -and $entry.Directory.Name -like '*.dist-info') {
            # The launchers in Scripts are not shipped, and their hashes contain
            # the build folder's path.
            $lines = [IO.File]::ReadAllLines($entry.FullName) | Where-Object { $_ -notlike '../../Scripts/*' }
            [IO.File]::WriteAllText($destination, (($lines -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))
            continue
        }
        [IO.File]::Copy($entry.FullName, $destination, $true)
    }
}

function Get-DistributionMetadata {
    param([string]$SitePackagesPath)
    $result = [System.Collections.Generic.List[object]]::new()
    foreach ($directory in @(Get-ChildItem -LiteralPath $SitePackagesPath -Directory -Filter '*.dist-info' | Sort-Object Name)) {
        $metadataPath = Join-Path $directory.FullName 'METADATA'
        Assert-File -Path $metadataPath -Label "distribution metadata $($directory.Name)"
        $metadata = [IO.File]::ReadAllText($metadataPath)
        $nameMatch = [regex]::Match($metadata, '(?m)^Name:[ \t]*(.+?)\s*$')
        $versionMatch = [regex]::Match($metadata, '(?m)^Version:[ \t]*(.+?)\s*$')
        if (-not $nameMatch.Success -or -not $versionMatch.Success) { throw "Distribution metadata is incomplete: $metadataPath" }
        $result.Add([pscustomobject]@{
            name = $nameMatch.Groups[1].Value.Trim()
            version = $versionMatch.Groups[1].Value.Trim()
            directory = $directory.Name
        })
    }
    return @($result)
}

function Get-RuntimeFiles {
    param([string]$RuntimeRoot)
    $manifestPath = Join-Path $RuntimeRoot 'RUNTIME_MANIFEST.json'
    $records = [System.Collections.Generic.List[object]]::new()
    foreach ($file in @(Get-ChildItem -LiteralPath $RuntimeRoot -File -Recurse | Sort-Object FullName)) {
        if ($file.FullName -ceq $manifestPath) { continue }
        if (($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "Assembled SearXNG runtime contains a reparse point: $($file.FullName)" }
        $relative = $file.FullName.Substring($RuntimeRoot.Length + 1).Replace('\', '/')
        $records.Add([pscustomobject]@{
            path = $relative
            sha256 = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        })
    }
    return @($records)
}

function Get-RuntimeInventorySha256 {
    param([object[]]$Files)
    return Get-SearxngRuntimeInventorySha256 -Files $Files
}

function Assert-RuntimeMatchesManifest {
    param([string]$RuntimeRoot, [object]$Lock)
    return (Assert-ValidatedSearxngRuntime -RuntimeRoot $RuntimeRoot -Lock $Lock).Manifest
}

$scriptDirectory = Split-Path -Parent $MyInvocation.MyCommand.Path
$projectRoot = (Resolve-Path -LiteralPath (Join-Path $scriptDirectory '..')).ProviderPath
$lockPath = Join-Path $scriptDirectory 'searxng_runtime.lock.json'
$requirementsLockPath = Join-Path $scriptDirectory 'searxng_runtime_requirements.txt'
$runnerSource = Join-Path $scriptDirectory 'searxng_run_server.py'
$settingsTemplateSource = Join-Path $scriptDirectory 'searxng_settings_template.yml'
Assert-File -Path $lockPath -Label 'pinned SearXNG/Python runtime lock'
Assert-File -Path $requirementsLockPath -Label 'exact SearXNG Python dependency lock'
Assert-File -Path $runnerSource -Label 'managed SearXNG launcher source'
Assert-File -Path $settingsTemplateSource -Label 'safe per-user SearXNG settings template'
$lock = Get-Content -LiteralPath $lockPath -Raw | ConvertFrom-Json
if ($lock.schemaVersion -ne 1) { throw 'Unsupported SearXNG runtime lock schema.' }
if ($lock.runtimeInventorySha256 -cnotmatch '\A[0-9a-f]{64}\z') { throw 'SearXNG runtime lock has no valid pinned file-list/content digest.' }
$requirements = [System.Collections.Generic.Dictionary[string, string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($line in @(Get-Content -LiteralPath $requirementsLockPath | Where-Object { -not [string]::IsNullOrWhiteSpace($_) -and $_ -notmatch '^\s*#' })) {
    if ($line -cnotmatch '^\s*([A-Za-z0-9_.-]+)(?:\[[A-Za-z0-9_,.-]+\])?==([^\s;]+)\s*$') {
        throw "SearXNG dependency lock has a non-exact requirement: '$line'."
    }
    $normalizedName = ($Matches[1] -replace '[._-]', '').ToLowerInvariant()
    if ($requirements.ContainsKey($normalizedName)) { throw "SearXNG dependency lock repeats '$($Matches[1])'." }
    $requirements.Add($normalizedName, $Matches[2])
}
if ($requirements.Count -ne @($lock.distributions).Count) { throw 'SearXNG dependency lock count differs from the runtime distribution lock.' }
foreach ($distribution in $lock.distributions) {
    $normalizedName = ([string]$distribution.name -replace '[._-]', '').ToLowerInvariant()
    if (-not $requirements.ContainsKey($normalizedName) -or $requirements[$normalizedName] -cne $distribution.version) {
        throw "SearXNG dependency requirement lock differs from runtime distribution '$($distribution.name)==$($distribution.version)'."
    }
}

if ([string]::IsNullOrWhiteSpace($SourceRoot)) { $SourceRoot = Join-Path $projectRoot 'bin\searxng' }
$SourceRoot = [IO.Path]::GetFullPath($SourceRoot)
if ([string]::IsNullOrWhiteSpace($VenvRoot)) { $VenvRoot = Join-Path $SourceRoot '.venv' }
$VenvRoot = [IO.Path]::GetFullPath($VenvRoot)
if ($StageDebug) {
    $OutputPath = Join-Path $projectRoot 'rust\target\debug\bin\searxng'
} elseif ([string]::IsNullOrWhiteSpace($OutputPath)) {
    throw 'Specify OutputPath or use -StageDebug.'
}
$OutputPath = Get-ContainedPath -Path $OutputPath -AllowedRoots @($projectRoot, [IO.Path]::GetTempPath()) -Label 'SearXNG runtime output'

Assert-Directory -Path $SourceRoot -Label 'pinned SearXNG checkout'
Assert-Directory -Path (Join-Path $SourceRoot 'searx') -Label 'SearXNG package source'
Assert-Directory -Path (Join-Path $SourceRoot '.git') -Label 'SearXNG checkout metadata'
Assert-Directory -Path $VenvRoot -Label 'build virtual environment'
$venvConfigPath = Join-Path $VenvRoot 'pyvenv.cfg'
Assert-File -Path $venvConfigPath -Label 'virtual environment configuration'
$venvConfig = [IO.File]::ReadAllText($venvConfigPath)
$homeMatch = [regex]::Match($venvConfig, '(?m)^home\s*=\s*(.+?)\s*$')
$versionMatch = [regex]::Match($venvConfig, '(?m)^version_info\s*=\s*(.+?)\s*$')
if (-not $homeMatch.Success -or -not $versionMatch.Success -or $versionMatch.Groups[1].Value -cne $lock.pythonVersion) {
    throw "SearXNG build virtual environment must use CPython $($lock.pythonVersion)."
}
$pythonRoot = [IO.Path]::GetFullPath($homeMatch.Groups[1].Value.Trim())
$basePython = Join-Path $pythonRoot 'python.exe'
$venvPython = Join-Path $VenvRoot 'Scripts\python.exe'
Assert-File -Path $basePython -Label 'base CPython executable'
Assert-File -Path $venvPython -Label 'virtual-environment CPython executable'
$versionProbe = 'import sys; print(sys.version.split()[0] + chr(124) + str(sys.maxsize))'
$baseVersion = (& $basePython -I -S -c $versionProbe | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $baseVersion -notmatch ('\A' + [regex]::Escape($lock.pythonVersion) + '\|[0-9]+\z') -or [long]($baseVersion.Split('|')[1]) -le 4294967295) {
    throw "Base CPython must be a working x64 $($lock.pythonVersion) installation; got '$baseVersion'."
}
$venvVersion = (& $venvPython -I -S -c $versionProbe | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $venvVersion -cne $baseVersion) { throw "SearXNG virtual environment interpreter does not match its CPython base: '$venvVersion'." }

$gitCommit = (& git -C $SourceRoot rev-parse --verify HEAD 2>&1 | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $gitCommit -cne $lock.source.commit) { throw "SearXNG source checkout is not the pinned commit $($lock.source.commit): '$gitCommit'." }
$trackedChanges = @(& git -C $SourceRoot status --porcelain --untracked-files=no -- searx 2>&1)
if ($LASTEXITCODE -ne 0 -or $trackedChanges.Count -gt 0) { throw 'Pinned SearXNG source contains tracked changes under searx/.' }
$versionSource = Join-Path $SourceRoot 'searx\version_frozen.py'
Assert-File -Path $versionSource -Label 'frozen SearXNG version source'
$versionText = [IO.File]::ReadAllText($versionSource)
$sourceVersionMatch = [regex]::Match($versionText, '(?m)^VERSION_STRING\s*=\s*["'']([^"'']+)["'']')
if (-not $sourceVersionMatch.Success -or $sourceVersionMatch.Groups[1].Value -cne $lock.source.version) {
    throw "SearXNG frozen version does not match the lock: '$($sourceVersionMatch.Groups[1].Value)'."
}

$sitePackages = Join-Path $VenvRoot 'Lib\site-packages'
Assert-Directory -Path $sitePackages -Label 'locked build virtual-environment site-packages'
Assert-NoReparsePoints -DirectoryPath $sitePackages -Label 'SearXNG build dependencies'
$ignoredVenvEntries = @('_virtualenv.pth', '_virtualenv.py', '__pycache__')
$actualSiteEntries = @(Get-ChildItem -LiteralPath $sitePackages -Force | Where-Object { $_.Name -notin $ignoredVenvEntries } | Select-Object -ExpandProperty Name | Sort-Object)
$expectedSiteEntries = @($lock.sitePackagesEntries | Sort-Object)
if ((Compare-Object -ReferenceObject $expectedSiteEntries -DifferenceObject $actualSiteEntries).Count -gt 0) {
    throw 'SearXNG virtual-environment site-packages files differ from the locked inventory.'
}
$actualDistributions = @(Get-DistributionMetadata -SitePackagesPath $sitePackages)
$expectedDistributions = @($lock.distributions | Sort-Object { $_.name.ToLowerInvariant() })
if ($actualDistributions.Count -ne $expectedDistributions.Count) { throw 'SearXNG dependency distribution count differs from the locked inventory.' }
for ($index = 0; $index -lt $expectedDistributions.Count; $index++) {
    $actual = $actualDistributions | Where-Object { $_.name -ieq $expectedDistributions[$index].name } | Select-Object -First 1
    if ($null -eq $actual -or $actual.version -cne $expectedDistributions[$index].version -or $actual.directory -cne $expectedDistributions[$index].directory) {
        $actualDescription = if ($null -eq $actual) { '<missing>' } else { "$($actual.name) $($actual.version) $($actual.directory)" }
        throw "SearXNG dependency does not match the lock: expected '$($expectedDistributions[$index].name) $($expectedDistributions[$index].version) $($expectedDistributions[$index].directory)', got '$actualDescription'."
    }
}

$libRoot = Join-Path $pythonRoot 'Lib'
$dllRoot = Join-Path $pythonRoot 'DLLs'
Assert-Directory -Path $libRoot -Label 'CPython standard library'
Assert-Directory -Path $dllRoot -Label 'CPython extension modules and runtime DLLs'
Assert-NoReparsePoints -DirectoryPath $libRoot -Label 'CPython standard library'
Assert-NoReparsePoints -DirectoryPath $dllRoot -Label 'CPython DLL directory'
foreach ($name in @('python.exe', 'python3.dll', 'python314.dll', 'vcruntime140.dll', 'vcruntime140_1.dll', 'LICENSE.txt')) {
    Assert-File -Path (Join-Path $pythonRoot $name) -Label "CPython runtime file $name"
}

$sourceSettings = Join-Path $SourceRoot 'searx\settings.yml'
$sourceLicense = Join-Path $SourceRoot 'LICENSE'
Assert-File -Path $sourceSettings -Label 'upstream SearXNG default settings'
Assert-File -Path $sourceLicense -Label 'SearXNG AGPL license'
$trackedPackageFiles = @(& git -C $SourceRoot ls-files -- searx)
if ($LASTEXITCODE -ne 0 -or $trackedPackageFiles.Count -lt 100) { throw 'Pinned SearXNG source inventory could not be read or is incomplete.' }
foreach ($relative in $trackedPackageFiles) {
    if ([string]::IsNullOrWhiteSpace($relative) -or [IO.Path]::IsPathRooted($relative) -or $relative.Split('/') -contains '..') {
        throw "SearXNG tracked file path is invalid: '$relative'"
    }
    $path = Join-Path $SourceRoot ($relative.Replace('/', '\'))
    Assert-File -Path $path -Label "tracked SearXNG package file $relative"
}

$allowedRoots = @($projectRoot, [IO.Path]::GetTempPath())
$outputParent = Split-Path -Parent $OutputPath
if (-not (Test-Path -LiteralPath $outputParent -PathType Container)) { New-Item -ItemType Directory -Path $outputParent -Force | Out-Null }
$outputParent = Get-ContainedPath -Path $outputParent -AllowedRoots $allowedRoots -Label 'SearXNG runtime output parent'
$OutputPath = Get-ContainedPath -Path $OutputPath -AllowedRoots $allowedRoots -Label 'SearXNG runtime output'
if (Test-Path -LiteralPath $OutputPath) {
    if (-not $StageDebug) { throw "SearXNG runtime output already exists: $OutputPath" }
    Assert-Directory -Path $OutputPath -Label 'previous generated Debug SearXNG runtime'
}

$stageName = ".searxng-stage-$([Guid]::NewGuid().ToString('N'))"
$stagePath = Join-Path $outputParent $stageName
New-Item -ItemType Directory -Path $stagePath -Force | Out-Null
$stageOwnerPath = "$stagePath.pivon-owner"
$stageToken = [Guid]::NewGuid().ToString('N')
Set-Content -LiteralPath $stageOwnerPath -Value $stageToken -NoNewline -Encoding UTF8
$published = $false

try {
    $pythonOutput = Join-Path $stagePath 'python'
    $appOutput = Join-Path $stagePath 'app'
    New-Item -ItemType Directory -Path $pythonOutput,$appOutput | Out-Null
    foreach ($name in @('python.exe', 'python3.dll', 'python314.dll', 'vcruntime140.dll', 'vcruntime140_1.dll')) {
        Copy-FileToTree -Source (Join-Path $pythonRoot $name) -DestinationRoot $stagePath -RelativePath "python\$name" -Label "CPython runtime file $name"
    }
    Copy-FileToTree -Source (Join-Path $pythonRoot 'LICENSE.txt') -DestinationRoot $stagePath -RelativePath 'python\LICENSE.txt' -Label 'CPython license'

    $excludedStandardLibraryDirectories = @('site-packages', 'test', 'idlelib', 'tkinter', 'turtledemo', 'venv', 'ensurepip', '__pycache__')
    Copy-FilteredTree -SourceRoot $libRoot -DestinationRoot $stagePath -DestinationRelativeRoot 'python\Lib' `
        -Label 'CPython standard library' -ExcludedTopDirectories $excludedStandardLibraryDirectories -ExcludePythonCaches
    Copy-FilteredTree -SourceRoot $dllRoot -DestinationRoot $stagePath -DestinationRelativeRoot 'python\DLLs' `
        -Label 'CPython extension modules' -ExcludePythonCaches
    Copy-FilteredTree -SourceRoot $sitePackages -DestinationRoot $stagePath -DestinationRelativeRoot 'app\site-packages' `
        -Label 'locked SearXNG dependencies' -ExcludedFiles $ignoredVenvEntries -ExcludePythonCaches

    $pythonPathFile = @('Lib', 'DLLs', '..\app', '..\app\site-packages', 'import site') -join "`r`n"
    [IO.File]::WriteAllText((Join-Path $pythonOutput 'python314._pth'), ($pythonPathFile + "`r`n"), [Text.UTF8Encoding]::new($false))

    foreach ($relative in $trackedPackageFiles) {
        $source = Join-Path $SourceRoot ($relative.Replace('/', '\'))
        $destinationRelative = 'app\' + $relative.Replace('/', '\')
        if ($relative -ceq 'searx/settings.yml') {
            $content = [IO.File]::ReadAllText($source)
            $secretMatches = [regex]::Matches($content, '(?m)^[ \t]*secret_key[ \t]*:')
            if ($secretMatches.Count -ne 1) { throw 'Pinned SearXNG default settings must contain exactly one server.secret_key value.' }
            $content = [regex]::Replace($content, '(?m)^([ \t]*secret_key[ \t]*:[ \t]*).+$', '$1""')
            if ($content -match '(?i)ultrasecretkey') { throw 'SearXNG default secret placeholder was not sanitized.' }
            $destination = Join-Path $stagePath $destinationRelative
            [IO.File]::WriteAllText($destination, $content, [Text.UTF8Encoding]::new($false))
        } else {
            Copy-FileToTree -Source $source -DestinationRoot $stagePath -RelativePath $destinationRelative -Label "tracked SearXNG package file $relative"
        }
    }
    Copy-FileToTree -Source $runnerSource -DestinationRoot $stagePath -RelativePath 'app\run_server.py' -Label 'managed SearXNG launcher'
    Copy-FileToTree -Source $settingsTemplateSource -DestinationRoot $stagePath -RelativePath 'app\settings.yml' -Label 'safe user settings template'
    Copy-FileToTree -Source $sourceLicense -DestinationRoot $stagePath -RelativePath 'app\LICENSE-SEARXNG' -Label 'SearXNG AGPL license'

    foreach ($candidate in @(Get-ChildItem -LiteralPath $stagePath -File -Recurse)) {
        if ($candidate.Extension -in @('.pyc', '.pyo') -or $candidate.FullName -match '(?i)[\\/](\.git|\.venv|__pycache__)[\\/]') {
            throw "SearXNG runtime assembly contains a forbidden build/cache file: $($candidate.FullName)"
        }
    }

    $sourceVersion = $sourceVersionMatch.Groups[1].Value
    $runtimeFiles = @(Get-RuntimeFiles -RuntimeRoot $stagePath)
    $runtimeInventorySha256 = Get-RuntimeInventorySha256 -Files $runtimeFiles
    if ($runtimeInventorySha256 -cne $lock.runtimeInventorySha256) {
        throw "SearXNG runtime file-list/content digest differs from the pinned lock: $runtimeInventorySha256"
    }
    $runtimeManifest = [ordered]@{
        schemaVersion = 1
        source = [ordered]@{ commit = $gitCommit; version = $sourceVersion }
        pythonVersion = $lock.pythonVersion
        runtimeInventorySha256 = $runtimeInventorySha256
        distributions = @($lock.distributions)
        files = $runtimeFiles
    }
    $runtimeManifestPath = Join-Path $stagePath 'RUNTIME_MANIFEST.json'
    [IO.File]::WriteAllText($runtimeManifestPath, (ConvertTo-Json -InputObject $runtimeManifest -Depth 16) + "`n", [Text.UTF8Encoding]::new($false))
    [void](Assert-RuntimeMatchesManifest -RuntimeRoot $stagePath -Lock $lock)

    if (Test-Path -LiteralPath $OutputPath) {
        $existingManifestPath = Join-Path $OutputPath 'RUNTIME_MANIFEST.json'
        Assert-File -Path $existingManifestPath -Label 'previous generated Debug runtime manifest'
        [void](Assert-RuntimeMatchesManifest -RuntimeRoot $OutputPath -Lock $lock)
        $oldResolved = Get-ContainedPath -Path $OutputPath -AllowedRoots @((Split-Path -Parent $OutputPath)) -Label 'old Debug runtime cleanup target'
        Remove-Item -LiteralPath $oldResolved -Recurse -Force -ErrorAction Stop
    }
    Move-Item -LiteralPath $stagePath -Destination $OutputPath -ErrorAction Stop
    $published = $true
    Remove-Item -LiteralPath $stageOwnerPath -Force -ErrorAction Stop
    Write-Host "SearXNG runtime assembled at $OutputPath (SearXNG $sourceVersion, CPython $($lock.pythonVersion), $($runtimeFiles.Count) files)." -ForegroundColor Green
} finally {
    if (-not $published -and (Test-Path -LiteralPath $stagePath -PathType Container)) {
        $resolvedStage = Get-ContainedPath -Path $stagePath -AllowedRoots @($outputParent) -Label 'SearXNG staging cleanup target'
        if ((Test-Path -LiteralPath $stageOwnerPath -PathType Leaf) -and (Get-Content -LiteralPath $stageOwnerPath -Raw).Trim() -ceq $stageToken) {
            Remove-Item -LiteralPath $resolvedStage -Recurse -Force -ErrorAction Stop
            Remove-Item -LiteralPath $stageOwnerPath -Force -ErrorAction Stop
        } else {
            Write-Warning "SearXNG staging folder was not removed because its owner marker changed: $resolvedStage"
        }
    }
}
