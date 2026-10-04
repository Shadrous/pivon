[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$tempRoot = [System.IO.Path]::GetFullPath($env:TEMP)
$buildRoot = Join-Path $tempRoot ('PiertanovaStartupTest-' + [guid]::NewGuid().ToString('N'))

try {
    & cmake -S (Join-Path $repoRoot 'flutter/windows/runner/tests') -B $buildRoot -A x64
    if ($LASTEXITCODE -ne 0) { throw "CMake configure failed with exit code $LASTEXITCODE" }
    & cmake --build $buildRoot --config Release
    if ($LASTEXITCODE -ne 0) { throw "Startup test build failed with exit code $LASTEXITCODE" }

    $testExe = Join-Path $buildRoot 'Release/piertanova_startup_tests.exe'
    if (-not (Test-Path -LiteralPath $testExe -PathType Leaf)) {
        throw "Startup test executable is missing: $testExe"
    }
    & $testExe
    if ($LASTEXITCODE -ne 0) { throw "Startup tests failed with exit code $LASTEXITCODE" }
}
finally {
    $resolvedBuild = [System.IO.Path]::GetFullPath($buildRoot)
    $resolvedParent = [System.IO.Path]::GetDirectoryName($resolvedBuild)
    $resolvedLeaf = [System.IO.Path]::GetFileName($resolvedBuild)
    if ($resolvedParent -eq $tempRoot -and $resolvedLeaf -match '^PiertanovaStartupTest-[0-9a-f]{32}$' -and (Test-Path -LiteralPath $resolvedBuild)) {
        Remove-Item -LiteralPath $resolvedBuild -Recurse -Force
    }
}
