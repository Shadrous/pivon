<#
.SYNOPSIS
    Runs the Flutter test suite with a freshly generated and compiled Rust bridge.
.DESCRIPTION
    Keeps the generated Dart bindings and native piertanova_api.dll in the same
    build generation. This is the supported Flutter test entry point because the
    native bridge smoke test loads the release DLL when one is available.
#>

[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectRoot = (Resolve-Path (Join-Path $ScriptDir "..")).Path

Write-Host "[Piertanova Test] Generating Flutter Rust Bridge bindings..." -ForegroundColor Cyan
Push-Location $ProjectRoot
try {
    flutter_rust_bridge_codegen generate --config-file flutter_rust_bridge.yaml
    if ($LASTEXITCODE -ne 0) { throw "Flutter Rust Bridge code generation failed" }
} finally {
    Pop-Location
}

Write-Host "[Piertanova Test] Building the matching Rust API DLL..." -ForegroundColor Cyan
Push-Location (Join-Path $ProjectRoot "rust")
try {
    cargo build --release -p piertanova-api
    if ($LASTEXITCODE -ne 0) { throw "Rust API release build failed" }
} finally {
    Pop-Location
}

Write-Host "[Piertanova Test] Running Flutter tests..." -ForegroundColor Cyan
$testRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("piertanova-flutter-tests-{0}-{1}" -f $PID, [DateTime]::UtcNow.Ticks)
New-Item -ItemType Directory -Path $testRoot -Force | Out-Null
$previousTestDataDir = $env:PIERTANOVA_TEST_DATA_DIR
$env:PIERTANOVA_TEST_DATA_DIR = $testRoot
Push-Location (Join-Path $ProjectRoot "flutter")
try {
    flutter test
    if ($LASTEXITCODE -ne 0) { throw "Flutter tests failed" }
} finally {
    Pop-Location
    if ($null -eq $previousTestDataDir) {
        Remove-Item Env:PIERTANOVA_TEST_DATA_DIR -ErrorAction SilentlyContinue
    } else {
        $env:PIERTANOVA_TEST_DATA_DIR = $previousTestDataDir
    }
    Remove-Item -LiteralPath $testRoot -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "[Piertanova Test] Flutter tests passed." -ForegroundColor Green
