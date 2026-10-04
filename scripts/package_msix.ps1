<#
.SYNOPSIS
    Package a verified Piertanova release bundle as an MSIX.
.DESCRIPTION
    The source bundle is read-only. The manifest is patched in a private
    staging directory, checksums are regenerated for staged contents, and any
    requested signing failure is returned as an error. No certificate is
    created automatically. Unsigned, development and distribution signing are
    explicit modes with separate trust expectations. Packaging requires the
    caller-supplied SHA-256 of the builder's SHA256SUMS.txt so a self-updated
    checksum list cannot authenticate modified bundle contents.
#>

[CmdletBinding()]
param(
    [string]$Version = '0.5.0',
    [string]$BundleDir = '',
    [string]$OutputDir = 'dist',
    [string]$ExpectedBundleManifestHash = '',
    [ValidateSet('Unsigned', 'Development', 'Distribution')]
    [string]$SigningMode = 'Unsigned',
    [string]$Publisher = '',
    [string]$PfxPath = '',
    [string]$PfxPassword = '',
    [string]$MakeAppxPath = '',
    [string]$SignToolPath = ''
)

$ErrorActionPreference = 'Stop'

function Assert-ReleaseVersion {
    param([string]$Value)
    if ($Value -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z') {
        throw "Version must contain exactly three numeric components (for example, 0.5.0): '$Value'"
    }
    $parts = @($Value.Split('.'))
    foreach ($part in $parts) {
        $numeric = 0
        if (-not [int]::TryParse($part, [ref]$numeric) -or $numeric -gt 65535) {
            throw "MSIX version components must be between 0 and 65535: '$Value'"
        }
    }
}

function Resolve-ReleaseRelativePath {
    param([string]$BasePath, [string]$RelativePath, [string]$Label)
    if ([string]::IsNullOrWhiteSpace($RelativePath)) { throw "$Label must not be empty." }
    if ([System.IO.Path]::IsPathRooted($RelativePath) -or $RelativePath -match '^[A-Za-z]:') {
        throw "$Label must be relative to the project root: '$RelativePath'"
    }
    $normalized = $RelativePath.Replace('/', '\')
    foreach ($segment in $normalized.Split([char]'\')) {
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
    param([string]$ChildPath, [string]$ParentPath, [string]$Label, [switch]$AllowEqual)
    $child = [System.IO.Path]::GetFullPath($ChildPath).TrimEnd('\')
    $parent = [System.IO.Path]::GetFullPath($ParentPath).TrimEnd('\')
    if ($AllowEqual -and [string]::Equals($child, $parent, [System.StringComparison]::OrdinalIgnoreCase)) { return }
    if (-not $child.StartsWith(($parent + '\'), [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "$Label resolves outside its allowed parent. Resolved path: '$child'"
    }
}

function Assert-RequiredLeaf {
    param([string]$Path, [string]$Label)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Required release input is missing ($Label): $Path" }
    $item = Get-Item -LiteralPath $Path -Force
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Required release input is a reparse point: '$Path'"
    }
}

function Assert-NoReparsePoints {
    param([string]$DirectoryPath, [string]$Label)
    foreach ($entry in @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -Force)) {
        if (($entry.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "$Label contains a reparse point: '$($entry.FullName)'"
        }
    }
}

function Find-WindowsSdkTool {
    param([string]$ToolName)
    $programFilesX86 = [System.Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if (-not [string]::IsNullOrWhiteSpace($programFilesX86)) {
        $sdkBase = Join-Path $programFilesX86 'Windows Kits\10\bin'
        if (Test-Path -LiteralPath $sdkBase -PathType Container) {
            $matches = @(Get-ChildItem -LiteralPath $sdkBase -Filter $ToolName -Recurse -File -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match '[\\/]x64[\\/]' } |
                Sort-Object FullName -Descending)
            if ($matches.Count -gt 0) { return $matches[0].FullName }
        }
    }
    $command = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($null -ne $command) { return $command.Source }
    return $null
}

function Assert-PfxPublisherMatch {
    param([string]$CertificatePath, [string]$Password, [string]$ExpectedPublisher, [string]$Mode)
    $certificate = $null
    try {
        $certificate = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
            $CertificatePath,
            $Password,
            [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::EphemeralKeySet
        )
    } catch {
        throw 'Could not read the supplied signing PFX. Check its file and password.'
    }
    try {
        if (-not $certificate.HasPrivateKey) {
            throw 'The supplied signing PFX does not contain a private signing key.'
        }
        $requestedName = [System.Security.Cryptography.X509Certificates.X500DistinguishedName]::new($ExpectedPublisher)
        $certificateSubject = [Convert]::ToBase64String($certificate.SubjectName.RawData)
        $requestedSubject = [Convert]::ToBase64String($requestedName.RawData)
        if ($certificateSubject -cne $requestedSubject) {
            throw 'The supplied PFX certificate subject does not match the AppxManifest Publisher identity.'
        }
        if ($Mode -eq 'Distribution') {
            $codeSigningOid = '1.3.6.1.5.5.7.3.3'
            $eku = @($certificate.Extensions | Where-Object { $_.Oid.Value -eq '2.5.29.37' } | Select-Object -First 1)
            if ($eku.Count -eq 0 -or @($eku[0].EnhancedKeyUsages | Where-Object { $_.Value -eq $codeSigningOid }).Count -eq 0) {
                throw 'Distribution signing requires a certificate with the Code Signing extended key usage.'
            }
            $chain = [System.Security.Cryptography.X509Certificates.X509Chain]::new()
            try {
                $chain.ChainPolicy.ApplicationPolicy.Add(
                    [System.Security.Cryptography.Oid]::new($codeSigningOid)
                ) | Out-Null
                $chain.ChainPolicy.RevocationMode = [System.Security.Cryptography.X509Certificates.X509RevocationMode]::NoCheck
                if (-not $chain.Build($certificate)) {
                    throw 'Distribution signing requires a Code Signing certificate that chains to a trusted root.'
                }
            } finally {
                $chain.Dispose()
            }
        }
    } finally {
        $certificate.Dispose()
    }
}

function Read-ReleaseChecksumMap {
    param([string]$DirectoryPath)
    $manifestPath = Join-Path $DirectoryPath 'SHA256SUMS.txt'
    Assert-RequiredLeaf -Path $manifestPath -Label 'bundle SHA-256 manifest'
    $map = [System.Collections.Generic.Dictionary[string, string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    $lines = @(Get-Content -LiteralPath $manifestPath)
    foreach ($line in $lines) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        if ($line -cnotmatch '\A([0-9a-fA-F]{64})  (.+)\z') { throw "Malformed checksum row in $manifestPath" }
        $relative = $Matches[2].Replace('/', '\')
        if ([System.IO.Path]::IsPathRooted($relative) -or $relative -match '^[A-Za-z]:') {
            throw "Checksum path is rooted: '$relative'"
        }
        foreach ($segment in $relative.Split([char]'\')) {
            if ([string]::IsNullOrWhiteSpace($segment) -or $segment -in @('.', '..')) {
                throw "Checksum path contains a traversal segment: '$relative'"
            }
        }
        if ($map.ContainsKey($relative)) { throw "Duplicate checksum path: '$relative'" }
        $map.Add($relative, $Matches[1].ToLowerInvariant())
    }
    return $map
}

function Assert-ReleaseBundleChecksums {
    param([string]$DirectoryPath)
    $manifest = Read-ReleaseChecksumMap -DirectoryPath $DirectoryPath
    $checksumPath = Join-Path $DirectoryPath 'SHA256SUMS.txt'
    $files = @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -File | Where-Object { $_.FullName -cne $checksumPath })
    $actual = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($file in $files) {
        $relative = $file.FullName.Substring($DirectoryPath.Length + 1).Replace('\', '/')
        [void]$actual.Add($relative.Replace('/', '\'))
        $key = $relative.Replace('/', '\')
        if (-not $manifest.ContainsKey($key)) { throw "Bundle contains a file without a checksum: '$relative'" }
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($hash -cne $manifest[$key]) { throw "Bundle checksum mismatch: '$relative'" }
    }
    foreach ($key in $manifest.Keys) {
        if (-not $actual.Contains($key)) { throw "Checksum manifest names a file that is missing: '$key'" }
    }
}

function Get-SearxngRuntimeInventorySha256 {
    param([object[]]$Files)
    $canonicalLines = [System.Collections.Generic.List[string]]::new()
    foreach ($record in $Files) {
        $path = [string]$record.path
        $hash = ([string]$record.sha256).ToLowerInvariant()
        $canonicalLines.Add("$path`t$hash`n")
    }
    $canonicalLines.Sort([StringComparer]::Ordinal)
    $canonicalContent = [string]::Concat($canonicalLines.ToArray())
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([Text.UTF8Encoding]::new($false).GetBytes($canonicalContent))
        return [BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Get-ValidatedSearxngRuntimeInventory {
    param([string]$BundleRoot)
    $runtimeRoot = Join-Path $BundleRoot 'bin\searxng'
    $runtimeManifestPath = Join-Path $runtimeRoot 'RUNTIME_MANIFEST.json'
    $lockPath = Join-Path $scriptDirectory 'searxng_runtime.lock.json'
    Assert-RequiredLeaf -Path $runtimeManifestPath -Label 'SearXNG portable runtime manifest'
    Assert-RequiredLeaf -Path $lockPath -Label 'pinned SearXNG runtime lock'
    $lock = Get-Content -LiteralPath $lockPath -Raw | ConvertFrom-Json
    $manifest = Get-Content -LiteralPath $runtimeManifestPath -Raw | ConvertFrom-Json
    if ($lock.runtimeInventorySha256 -cnotmatch '\A[0-9a-f]{64}\z') { throw 'Pinned SearXNG runtime lock has no valid file-list/content digest.' }
    if ($manifest.schemaVersion -ne 1 -or
        $manifest.source.commit -cne $lock.source.commit -or
        $manifest.source.version -cne $lock.source.version -or
        $manifest.pythonVersion -cne $lock.pythonVersion) {
        throw 'SearXNG runtime manifest does not match the pinned source and Python lock.'
    }
    $lockedDistributions = @($lock.distributions | ForEach-Object { "$($_.name)|$($_.version)|$($_.directory)" } | Sort-Object) -join "`n"
    $bundledDistributions = @($manifest.distributions | ForEach-Object { "$($_.name)|$($_.version)|$($_.directory)" } | Sort-Object) -join "`n"
    if ($lockedDistributions -cne $bundledDistributions) { throw 'SearXNG runtime distribution inventory differs from the pinned lock.' }

    $files = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    $directories = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($record in @($manifest.files)) {
        $relative = [string]$record.path
        if ([string]::IsNullOrWhiteSpace($relative) -or $relative.Contains('\') -or [IO.Path]::IsPathRooted($relative) -or
            $relative.Split('/') -contains '..' -or $record.sha256 -cnotmatch '\A[0-9a-f]{64}\z') {
            throw "SearXNG runtime manifest contains an invalid file record: '$relative'"
        }
        if (-not $files.Add($relative)) { throw "SearXNG runtime manifest repeats '$relative'." }
        $filePath = Join-Path $runtimeRoot ($relative.Replace('/', '\'))
        Assert-RequiredLeaf -Path $filePath -Label "SearXNG runtime file $relative"
        $actualHash = (Get-FileHash -LiteralPath $filePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actualHash -cne $record.sha256) { throw "SearXNG runtime file hash differs from its manifest: '$relative'." }
        $parent = [IO.Path]::GetDirectoryName($relative.Replace('/', '\'))
        while (-not [string]::IsNullOrEmpty($parent)) {
            [void]$directories.Add($parent.Replace('\', '/'))
            $parent = [IO.Path]::GetDirectoryName($parent)
        }
    }
    $computedRuntimeDigest = Get-SearxngRuntimeInventorySha256 -Files @($manifest.files)
    if ($computedRuntimeDigest -cne $lock.runtimeInventorySha256) {
        throw 'SearXNG runtime file-list/content digest differs from the pinned lock.'
    }
    if ($manifest.runtimeInventorySha256 -cne $computedRuntimeDigest) {
        throw 'SearXNG runtime manifest digest does not match its file records.'
    }
    foreach ($required in @(
        'python/python.exe', 'python/python3.dll', 'python/python314.dll', 'python/python314._pth',
        'python/LICENSE.txt', 'app/run_server.py', 'app/settings.yml', 'app/LICENSE-SEARXNG',
        'app/searx/settings.yml', 'app/searx/webapp.py', 'app/site-packages/waitress/__init__.py'
    )) {
        if (-not $files.Contains($required)) { throw "SearXNG runtime manifest is missing required file '$required'." }
    }
    $settingsTemplate = [IO.File]::ReadAllText((Join-Path $runtimeRoot 'app\settings.yml'))
    $upstreamSettings = [IO.File]::ReadAllText((Join-Path $runtimeRoot 'app\searx\settings.yml'))
    if ($settingsTemplate -notmatch '(?m)^\s*secret_key:\s*""\s*$' -or
        $upstreamSettings -notmatch '(?m)^\s*secret_key:\s*""(?:\s+#.*)?$' -or
        $settingsTemplate -match '(?i)ultrasecretkey' -or $upstreamSettings -match '(?i)ultrasecretkey') {
        throw 'SearXNG runtime contains a usable or shared secret instead of an empty per-user placeholder.'
    }
    $actualFiles = @(Get-ChildItem -LiteralPath $runtimeRoot -Recurse -File -Force | Where-Object { $_.FullName -cne $runtimeManifestPath })
    if ($actualFiles.Count -ne $files.Count) { throw 'SearXNG runtime has extra or missing files outside its internal manifest.' }
    foreach ($file in $actualFiles) {
        $relative = $file.FullName.Substring($runtimeRoot.Length + 1).Replace('/', '\')
        if (-not $files.Contains($relative.Replace('\', '/'))) { throw "SearXNG runtime contains an unlisted file: '$relative'." }
    }
    $actualDirectories = @(Get-ChildItem -LiteralPath $runtimeRoot -Recurse -Directory -Force)
    if ($actualDirectories.Count -ne ($directories.Count + 0)) { throw 'SearXNG runtime has extra or missing directories outside its internal manifest.' }
    foreach ($directory in $actualDirectories) {
        $relative = $directory.FullName.Substring($runtimeRoot.Length + 1).Replace('/', '\').Replace('\', '/')
        if (-not $directories.Contains($relative)) { throw "SearXNG runtime contains an unlisted directory: '$relative'." }
    }
    foreach ($forbidden in @('.git', '.venv', '__pycache__')) {
        if (@(Get-ChildItem -LiteralPath $runtimeRoot -Recurse -Force | Where-Object { $_.Name -ieq $forbidden }).Count -gt 0) {
            throw "SearXNG runtime contains forbidden build/cache directory '$forbidden'."
        }
    }
    if (@(Get-ChildItem -LiteralPath $runtimeRoot -Recurse -File | Where-Object { $_.Extension -in @('.pyc', '.pyo') }).Count -gt 0) {
        throw 'SearXNG runtime contains Python bytecode or cache files.'
    }
    return [pscustomobject]@{ Manifest = $manifest; Files = @($files); Directories = @($directories) }
}

function Assert-ReleaseBundleAllowlist {
    param([string]$DirectoryPath)
    $searxngInventory = Get-ValidatedSearxngRuntimeInventory -BundleRoot $DirectoryPath
    $expectedFiles = @(
        'piertanova.exe', 'piertanova-cli.exe', 'piertanova_api.dll', 'flutter_windows.dll',
        'file_selector_windows_plugin.dll', 'native_assets.json', 'LICENSE-APACHE',
        'PIERTANOVA_RELEASE_BUNDLE.txt', 'FIRST_RUN.txt', 'SHA256SUMS.txt', 'bin\searxng\RUNTIME_MANIFEST.json',
        'data\app.so', 'data\icudtl.dat',
        'data\flutter_assets\AssetManifest.bin', 'data\flutter_assets\FontManifest.json',
        'data\flutter_assets\NativeAssetsManifest.json', 'data\flutter_assets\NOTICES.Z',
        'data\flutter_assets\fonts\MaterialIcons-Regular.otf',
        'data\flutter_assets\shaders\ink_sparkle.frag',
        'data\flutter_assets\shaders\stretch_effect.frag',
        'config\default.toml', 'Assets\Piertanova.png', 'scripts\install_service.ps1',
        'scripts\uninstall_service.ps1', 'scripts\startup_contract.ps1',
        'bin\llama\llama-server.exe', 'bin\llama\llama-server-impl.dll',
        'bin\llama\llama.dll', 'bin\llama\llama-common.dll', 'bin\llama\mtmd.dll',
        'bin\llama\ggml.dll', 'bin\llama\ggml-base.dll', 'bin\llama\ggml-cuda.dll',
        'bin\llama\ggml-rpc.dll',
        'bin\llama\ggml-cpu-alderlake.dll', 'bin\llama\ggml-cpu-cannonlake.dll',
        'bin\llama\ggml-cpu-cascadelake.dll', 'bin\llama\ggml-cpu-cooperlake.dll',
        'bin\llama\ggml-cpu-haswell.dll', 'bin\llama\ggml-cpu-icelake.dll',
        'bin\llama\ggml-cpu-ivybridge.dll', 'bin\llama\ggml-cpu-piledriver.dll',
        'bin\llama\ggml-cpu-sandybridge.dll', 'bin\llama\ggml-cpu-sapphirerapids.dll',
        'bin\llama\ggml-cpu-skylakex.dll', 'bin\llama\ggml-cpu-sse42.dll',
        'bin\llama\ggml-cpu-x64.dll', 'bin\llama\ggml-cpu-zen4.dll',
        'bin\llama\cudart64_13.dll', 'bin\llama\cublas64_13.dll',
        'bin\llama\cublasLt64_13.dll', 'bin\llama\libomp.dll',
        'bin\llama\LICENSE-LLVM-OpenMP'
    )
    foreach ($relative in $searxngInventory.Files) { $expectedFiles += "bin\searxng\$($relative.Replace('/', '\'))" }
    $expectedSet = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($relative in $expectedFiles) { [void]$expectedSet.Add($relative) }

    $allowedDirectories = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($relative in @(
        'Assets', 'bin', 'bin\llama', 'config', 'data', 'data\flutter_assets',
        'data\flutter_assets\fonts', 'data\flutter_assets\shaders', 'scripts', 'bin\searxng'
    )) {
        [void]$allowedDirectories.Add($relative)
    }
    foreach ($relative in $searxngInventory.Directories) { [void]$allowedDirectories.Add("bin\searxng\$($relative.Replace('/', '\'))") }
    $actualFiles = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)

    foreach ($entry in @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -Force)) {
        $relative = $entry.FullName.Substring($DirectoryPath.Length + 1).Replace('/', '\')
        if ($entry.PSIsContainer) {
            if (-not $allowedDirectories.Contains($relative)) {
                throw "Release bundle contains an unapproved path: '$relative'"
            }
            continue
        }

        [void]$actualFiles.Add($relative)
        if (-not $expectedSet.Contains($relative)) { throw "Release bundle contains an unapproved path: '$relative'" }
    }

    foreach ($relative in $expectedFiles) {
        if (-not $actualFiles.Contains($relative)) { throw "Release bundle is missing an allowlisted file: '$relative'" }
    }
}

function Write-ReleaseChecksums {
    param([string]$DirectoryPath)
    $manifestPath = Join-Path $DirectoryPath 'SHA256SUMS.txt'
    $files = @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -File | Where-Object { $_.FullName -cne $manifestPath } | Sort-Object FullName)
    $lines = foreach ($file in $files) {
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $relative = $file.FullName.Substring($DirectoryPath.Length + 1).Replace('\', '/')
        "$hash  $relative"
    }
    Set-Content -LiteralPath $manifestPath -Value $lines -Encoding UTF8
}

Assert-ReleaseVersion -Value $Version
if ([string]::IsNullOrWhiteSpace($Publisher) -or $Publisher -match '[\r\n\x00]') {
    throw 'Publisher must be supplied explicitly and must be a single certificate subject string.'
}
if ($ExpectedBundleManifestHash -cnotmatch '\A[0-9a-fA-F]{64}\z') {
    throw 'ExpectedBundleManifestHash must be the 64-character SHA-256 of SHA256SUMS.txt returned by the trusted release builder.'
}
if ($Publisher -match '(?i)placeholder|replace[_ -]?with|example') {
    throw 'Publisher cannot be a placeholder identity.'
}
if ($SigningMode -eq 'Unsigned' -and (-not [string]::IsNullOrWhiteSpace($PfxPath) -or -not [string]::IsNullOrWhiteSpace($PfxPassword))) {
    throw 'Unsigned mode does not accept certificate inputs. Choose Development or Distribution to sign.'
}
if ($SigningMode -ne 'Unsigned' -and [string]::IsNullOrWhiteSpace($PfxPath)) {
    throw "$SigningMode signing requires an explicit PFX certificate path. No certificate will be generated automatically."
}

$scriptDirectory = Split-Path -Parent $MyInvocation.MyCommand.Path
$projectRoot = (Resolve-Path -LiteralPath (Join-Path $scriptDirectory '..')).ProviderPath
$physicalProjectRoot = Resolve-ReleasePhysicalPath -Path $projectRoot
$outputRoot = Resolve-ReleaseRelativePath -BasePath $physicalProjectRoot -RelativePath $OutputDir -Label 'OutputDir'
$outputSegments = $OutputDir.Replace('/', '\').Split([char]'\')
if ($outputSegments[0].ToLowerInvariant() -in @('data', 'bin', 'rust', 'flutter', '.git', 'windows', 'scripts')) {
    throw "OutputDir cannot be placed under a protected project directory: '$OutputDir'"
}
$bundleName = "Piertanova-v$Version-win-x64"
if ([string]::IsNullOrWhiteSpace($BundleDir)) { $BundleDir = Join-Path $OutputDir $bundleName }
$bundlePath = Resolve-ReleaseRelativePath -BasePath $physicalProjectRoot -RelativePath $BundleDir -Label 'BundleDir'
$bundlePhysical = Resolve-ReleasePhysicalPath -Path $bundlePath
Assert-ReleaseContainedPath -ChildPath $bundlePhysical -ParentPath $physicalProjectRoot -Label 'Bundle source'
if (-not (Test-Path -LiteralPath $bundlePhysical -PathType Container)) {
    throw "Verified release bundle is missing at '$bundlePath'. Run scripts/build_release.ps1 first."
}
Assert-NoReparsePoints -DirectoryPath $bundlePhysical -Label 'Release bundle'
Assert-ReleaseBundleAllowlist -DirectoryPath $bundlePhysical
$actualBundleManifestHash = (Get-FileHash -LiteralPath (Join-Path $bundlePhysical 'SHA256SUMS.txt') -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualBundleManifestHash -cne $ExpectedBundleManifestHash.Trim().ToLowerInvariant()) {
    throw 'Release bundle SHA256SUMS.txt does not match the caller-supplied trusted builder SHA-256.'
}
Write-Host " [Piertanova MSIX] Trusted builder checksum manifest matched: $actualBundleManifestHash" -ForegroundColor Cyan

$requiredBundleFiles = @(
    'piertanova.exe', 'piertanova-cli.exe', 'piertanova_api.dll', 'flutter_windows.dll',
    'file_selector_windows_plugin.dll', 'native_assets.json', 'data\app.so', 'data\icudtl.dat',
    'config\default.toml', 'bin\llama\llama-server.exe', 'FIRST_RUN.txt',
    'PIERTANOVA_RELEASE_BUNDLE.txt'
)
foreach ($relative in $requiredBundleFiles) {
    Assert-RequiredLeaf -Path (Join-Path $bundlePhysical $relative) -Label $relative
}
Assert-RequiredLeaf -Path (Join-Path $bundlePhysical 'data\flutter_assets\NativeAssetsManifest.json') -Label 'Flutter native asset manifest'
$marker = (Get-Content -LiteralPath (Join-Path $bundlePhysical 'PIERTANOVA_RELEASE_BUNDLE.txt') -Raw).Trim()
if ($marker -cne "Piertanova release bundle v$Version") { throw 'Release bundle version marker does not match the requested MSIX version.' }
if (-not (Select-String -LiteralPath (Join-Path $bundlePhysical 'FIRST_RUN.txt') -SimpleMatch 'gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf' -Quiet) -or
    -not (Select-String -LiteralPath (Join-Path $bundlePhysical 'FIRST_RUN.txt') -SimpleMatch 'nomic-embed-text-v2-moe.Q4_K_M.gguf' -Quiet)) {
    throw 'Release bundle does not declare both model first-run prerequisites.'
}
if (@(Get-ChildItem -LiteralPath $bundlePhysical -Recurse -File -Filter '*.gguf').Count -gt 0) {
    throw 'Release bundle contains model weights; models must remain first-run prerequisites.'
}
if (@(Get-ChildItem -LiteralPath $bundlePhysical -Recurse -File | Where-Object { $_.Name -ieq 'mcp_servers.json' }).Count -gt 0) {
    throw 'Release bundle contains local MCP server configuration.'
}
$bundleTemplateHash = (Get-FileHash -LiteralPath (Join-Path $bundlePhysical 'config\default.toml') -Algorithm SHA256).Hash
$approvedTemplateHash = (Get-FileHash -LiteralPath (Join-Path $physicalProjectRoot 'windows\packaging\default.toml') -Algorithm SHA256).Hash
if ($bundleTemplateHash -cne $approvedTemplateHash) { throw 'Release bundle configuration does not match the sanitized distribution template.' }
Assert-ReleaseBundleChecksums -DirectoryPath $bundlePhysical

$manifestSource = Join-Path $physicalProjectRoot 'windows\packaging\AppxManifest.xml'
Assert-RequiredLeaf -Path $manifestSource -Label 'MSIX manifest template'
if ([string]::IsNullOrWhiteSpace($MakeAppxPath)) { $MakeAppxPath = Find-WindowsSdkTool -ToolName 'MakeAppx.exe' }
if ([string]::IsNullOrWhiteSpace($MakeAppxPath) -or -not (Test-Path -LiteralPath $MakeAppxPath -PathType Leaf)) {
    throw 'MakeAppx.exe was not found. Install the Windows SDK or pass -MakeAppxPath.'
}
if ($SigningMode -ne 'Unsigned') {
    Assert-RequiredLeaf -Path $PfxPath -Label 'signing PFX'
    if ([string]::IsNullOrWhiteSpace($SignToolPath)) { $SignToolPath = Find-WindowsSdkTool -ToolName 'signtool.exe' }
    if ([string]::IsNullOrWhiteSpace($SignToolPath) -or -not (Test-Path -LiteralPath $SignToolPath -PathType Leaf)) {
        throw "signtool.exe is required for $SigningMode signing."
    }
    Assert-PfxPublisherMatch -CertificatePath $PfxPath -Password $PfxPassword -ExpectedPublisher $Publisher.Trim() -Mode $SigningMode
}

if (-not (Test-Path -LiteralPath $outputRoot -PathType Container)) { New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null }
$resolvedOutputRoot = Resolve-ReleasePhysicalPath -Path $outputRoot
Assert-ReleaseContainedPath -ChildPath $resolvedOutputRoot -ParentPath $physicalProjectRoot -Label 'Resolved MSIX output directory'
$msixPath = Join-Path $resolvedOutputRoot "Piertanova-v$Version-x64.msix"
$resolvedMsixPath = Resolve-ReleasePhysicalPath -Path $msixPath
Assert-ReleaseContainedPath -ChildPath $resolvedMsixPath -ParentPath $resolvedOutputRoot -Label 'MSIX output'
$msixOwnershipPath = "$msixPath.piertanova"
$msixMarkerText = "Piertanova MSIX v$Version ($SigningMode)"
if (Test-Path -LiteralPath $msixPath -PathType Leaf) {
    if (-not (Test-Path -LiteralPath $msixOwnershipPath -PathType Leaf) -or
        (Get-Content -LiteralPath $msixOwnershipPath -Raw).Trim() -cne $msixMarkerText) {
        throw "Refusing to overwrite an existing MSIX without its matching Piertanova ownership marker: $msixPath"
    }
}

$stageName = ".Piertanova-v$Version-msix-$([Guid]::NewGuid().ToString('N'))"
$stagePath = Join-Path $resolvedOutputRoot $stageName
$resolvedStagePath = Resolve-ReleasePhysicalPath -Path $stagePath
Assert-ReleaseContainedPath -ChildPath $resolvedStagePath -ParentPath $resolvedOutputRoot -Label 'MSIX staging cleanup target'
if (Test-Path -LiteralPath $stagePath) { throw "Unexpected pre-existing MSIX staging path: $stagePath" }
$tempMsixPath = Join-Path $resolvedOutputRoot ".Piertanova-v$Version-$([Guid]::NewGuid().ToString('N')).tmp.msix"
$resolvedTempMsixPath = Resolve-ReleasePhysicalPath -Path $tempMsixPath
Assert-ReleaseContainedPath -ChildPath $resolvedTempMsixPath -ParentPath $resolvedOutputRoot -Label 'Temporary MSIX cleanup target'
if (Test-Path -LiteralPath $tempMsixPath) { throw "Unexpected pre-existing temporary MSIX path: $tempMsixPath" }

try {
    New-Item -ItemType Directory -Path $stagePath -Force | Out-Null
    foreach ($entry in Get-ChildItem -LiteralPath $bundlePhysical -Force) {
        Copy-Item -LiteralPath $entry.FullName -Destination $stagePath -Recurse -Force -ErrorAction Stop
    }

    $manifest = [System.Xml.XmlDocument]::new()
    $manifest.PreserveWhitespace = $true
    $manifest.Load($manifestSource)
    $namespaces = [System.Xml.XmlNamespaceManager]::new($manifest.NameTable)
    $namespaces.AddNamespace('appx', 'http://schemas.microsoft.com/appx/manifest/foundation/windows10')
    $identity = $manifest.SelectSingleNode('/appx:Package/appx:Identity', $namespaces)
    if ($null -eq $identity) { throw 'MSIX manifest is missing its Package/Identity element.' }
    $identity.SetAttribute('Publisher', $Publisher.Trim())
    $identity.SetAttribute('Version', "$Version.0")
    $stagedManifest = Join-Path $stagePath 'AppxManifest.xml'
    $manifest.Save($stagedManifest)

    foreach ($pathAttribute in @('Logo', 'Square150x150Logo', 'Square44x44Logo')) {
        $node = $manifest.SelectSingleNode("//*[@$pathAttribute]")
        if ($null -ne $node) {
            $relativeLogo = $node.GetAttribute($pathAttribute).Replace('/', '\')
            if ([System.IO.Path]::IsPathRooted($relativeLogo) -or $relativeLogo -match '(^|\\)\.\.($|\\)') {
                throw "MSIX manifest logo path is unsafe: '$relativeLogo'"
            }
            Assert-RequiredLeaf -Path (Join-Path $stagePath $relativeLogo) -Label "MSIX logo $relativeLogo"
        }
    }
    Write-ReleaseChecksums -DirectoryPath $stagePath
    Assert-ReleaseBundleChecksums -DirectoryPath $stagePath

    Write-Host " [Piertanova MSIX] Packing verified bundle in $SigningMode mode..." -ForegroundColor Cyan
    & $MakeAppxPath pack /d $stagePath /p $tempMsixPath /o
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed with exit code $LASTEXITCODE" }
    Assert-RequiredLeaf -Path $tempMsixPath -Label 'MakeAppx output package'

    if ($SigningMode -ne 'Unsigned') {
        if ($SigningMode -eq 'Development') {
            Write-Host ' [Piertanova MSIX] Signing with an explicitly supplied development certificate; Windows will not treat it as a public publisher trust.' -ForegroundColor Yellow
        } else {
            Write-Host ' [Piertanova MSIX] Signing for distribution. The certificate subject must match the supplied Publisher identity.' -ForegroundColor Cyan
        }
        if ([string]::IsNullOrWhiteSpace($PfxPassword)) {
            & $SignToolPath sign /fd SHA256 /a /f $PfxPath $tempMsixPath
        } else {
            & $SignToolPath sign /fd SHA256 /a /f $PfxPath /p $PfxPassword $tempMsixPath
        }
        if ($LASTEXITCODE -ne 0) { throw "SignTool failed with exit code $LASTEXITCODE" }
    } else {
        Write-Host ' [Piertanova MSIX] Unsigned mode selected; this package has no signing certificate or trust assertion.' -ForegroundColor Yellow
    }

    if (Test-Path -LiteralPath $msixPath -PathType Leaf) {
        $resolvedExistingMsix = Resolve-ReleasePhysicalPath -Path $msixPath
        Assert-ReleaseContainedPath -ChildPath $resolvedExistingMsix -ParentPath $resolvedOutputRoot -Label 'Existing MSIX replacement target'
        if (-not (Test-Path -LiteralPath $msixOwnershipPath -PathType Leaf) -or
            (Get-Content -LiteralPath $msixOwnershipPath -Raw).Trim() -cne $msixMarkerText) {
            throw "Refusing to overwrite an existing MSIX without its matching ownership marker: $msixPath"
        }
        Remove-Item -LiteralPath $msixPath -Force -ErrorAction Stop
    }
    Move-Item -LiteralPath $tempMsixPath -Destination $msixPath -Force -ErrorAction Stop
    Set-Content -LiteralPath $msixOwnershipPath -Value $msixMarkerText -Encoding UTF8
    Write-Host " [SUCCESS] Created $SigningMode MSIX package: $msixPath" -ForegroundColor Green
} finally {
    if (Test-Path -LiteralPath $tempMsixPath -PathType Leaf) {
        $cleanupTarget = Resolve-ReleasePhysicalPath -Path $tempMsixPath
        Assert-ReleaseContainedPath -ChildPath $cleanupTarget -ParentPath $resolvedOutputRoot -Label 'Temporary MSIX cleanup target'
        Remove-Item -LiteralPath $tempMsixPath -Force -ErrorAction Stop
    }
    if (Test-Path -LiteralPath $stagePath -PathType Container) {
        $cleanupTarget = Resolve-ReleasePhysicalPath -Path $stagePath
        Assert-ReleaseContainedPath -ChildPath $cleanupTarget -ParentPath $resolvedOutputRoot -Label 'MSIX staging cleanup target'
        Remove-Item -LiteralPath $stagePath -Recurse -Force -ErrorAction Stop
    }
}
