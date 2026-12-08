# Shared path-safety and SearXNG runtime manifest helpers for Windows release/packaging scripts.

function Assert-ReleaseVersion {
    param(
        [string]$Value,
        [switch]$MsixBounds
    )
    if ($Value -cnotmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z') {
        throw "Version must contain exactly three numeric components (for example, 0.5.0): '$Value'"
    }
    if ($MsixBounds) {
        foreach ($part in @($Value.Split('.'))) {
            $numeric = 0
            if (-not [int]::TryParse($part, [ref]$numeric) -or $numeric -gt 65535) {
                throw "MSIX version components must be between 0 and 65535: '$Value'"
            }
        }
    }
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

function Assert-NoReparsePoints {
    param([string]$DirectoryPath, [string]$Label)
    foreach ($entry in @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -Force)) {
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

function Assert-ValidatedSearxngRuntime {
    param(
        [string]$RuntimeRoot,
        [object]$Lock,
        [switch]$CheckDistributions
    )
    $manifestPath = Join-Path $RuntimeRoot 'RUNTIME_MANIFEST.json'
    Assert-RequiredLeaf -Path $manifestPath -Label 'SearXNG portable runtime manifest'
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    if ($Lock.runtimeInventorySha256 -cnotmatch '\A[0-9a-f]{64}\z') {
        throw 'Pinned SearXNG runtime lock has no valid file-list/content digest.'
    }
    if ($manifest.schemaVersion -ne 1 -or
        $manifest.source.commit -cne $Lock.source.commit -or
        $manifest.source.version -cne $Lock.source.version -or
        $manifest.pythonVersion -cne $Lock.pythonVersion -or
        $manifest.runtimeInventorySha256 -cne $Lock.runtimeInventorySha256) {
        throw "SearXNG runtime manifest does not match the pinned source/runtime lock: $RuntimeRoot"
    }
    if ($CheckDistributions) {
        $lockedDistributions = @($Lock.distributions | ForEach-Object { "$($_.name)|$($_.version)|$($_.directory)" } | Sort-Object) -join "`n"
        $bundledDistributions = @($manifest.distributions | ForEach-Object { "$($_.name)|$($_.version)|$($_.directory)" } | Sort-Object) -join "`n"
        if ($lockedDistributions -cne $bundledDistributions) {
            throw 'SearXNG runtime distribution inventory differs from the pinned lock.'
        }
    }

    $files = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    $directories = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($record in @($manifest.files)) {
        $relative = [string]$record.path
        if ([string]::IsNullOrWhiteSpace($relative) -or $relative.Contains('\') -or [IO.Path]::IsPathRooted($relative) -or
            $relative.Split('/') -contains '..' -or $record.sha256 -cnotmatch '\A[0-9a-f]{64}\z') {
            throw "SearXNG runtime manifest contains an invalid file record: '$relative'"
        }
        if (-not $files.Add($relative)) { throw "SearXNG runtime manifest repeats '$relative'." }
        $filePath = Join-Path $RuntimeRoot ($relative.Replace('/', '\'))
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
    if ($computedRuntimeDigest -cne $Lock.runtimeInventorySha256) {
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
    $settingsTemplate = [IO.File]::ReadAllText((Join-Path $RuntimeRoot 'app\settings.yml'))
    $upstreamSettings = [IO.File]::ReadAllText((Join-Path $RuntimeRoot 'app\searx\settings.yml'))
    if ($settingsTemplate -notmatch '(?m)^\s*secret_key:\s*""\s*$' -or
        $upstreamSettings -notmatch '(?m)^\s*secret_key:\s*""(?:\s+#.*)?$' -or
        $settingsTemplate -match '(?i)ultrasecretkey' -or $upstreamSettings -match '(?i)ultrasecretkey') {
        throw 'SearXNG runtime contains a usable or shared secret instead of an empty per-user placeholder.'
    }
    $actualFiles = @(Get-ChildItem -LiteralPath $RuntimeRoot -Recurse -File -Force | Where-Object { $_.FullName -cne $manifestPath })
    if ($actualFiles.Count -ne $files.Count) { throw 'SearXNG runtime has extra or missing files outside its internal manifest.' }
    foreach ($file in $actualFiles) {
        $relative = $file.FullName.Substring($RuntimeRoot.Length + 1).Replace('\', '/')
        if (-not $files.Contains($relative)) { throw "SearXNG runtime contains an unlisted file: '$relative'." }
    }
    $actualDirectories = @(Get-ChildItem -LiteralPath $RuntimeRoot -Recurse -Directory -Force)
    if ($actualDirectories.Count -ne $directories.Count) { throw 'SearXNG runtime has extra or missing directories outside its internal manifest.' }
    foreach ($directory in $actualDirectories) {
        $relative = $directory.FullName.Substring($RuntimeRoot.Length + 1).Replace('\', '/')
        if (-not $directories.Contains($relative)) { throw "SearXNG runtime contains an unlisted directory: '$relative'." }
    }
    foreach ($forbidden in @('.git', '.venv', '__pycache__')) {
        if (@(Get-ChildItem -LiteralPath $RuntimeRoot -Recurse -Force | Where-Object { $_.Name -ieq $forbidden }).Count -gt 0) {
            throw "SearXNG runtime contains forbidden build/cache directory '$forbidden'."
        }
    }
    if (@(Get-ChildItem -LiteralPath $RuntimeRoot -Recurse -File | Where-Object { $_.Extension -in @('.pyc', '.pyo') }).Count -gt 0) {
        throw 'SearXNG runtime contains Python bytecode or cache files.'
    }
    return [pscustomobject]@{ Manifest = $manifest; Files = @($files); Directories = @($directories) }
}
