<#
.SYNOPSIS
    Runs the Flutter test suite with a freshly generated and compiled Rust bridge.
.DESCRIPTION
    Keeps the generated Dart bindings and a feature-gated native bridge-test DLL
    in the same build generation. The test DLL has an isolated Cargo target path
    and the native smoke test requires its explicit path.
#>

[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectRoot = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$requiredBridgeVersion = "2.13.0"
$tempDirectory = [System.IO.Path]::GetTempPath().TrimEnd([char[]]@('\', '/'))
$testRoot = Join-Path $tempDirectory ("piertanova-flutter-tests-{0}-{1}" -f $PID, [DateTime]::UtcNow.Ticks)
$testTargetDir = Join-Path $testRoot "rust-target"
$testDataDir = Join-Path $testRoot "data"
$previousTestDataDir = $env:PIERTANOVA_TEST_DATA_DIR
$previousBridgeTestRoot = $env:PIERTANOVA_BRIDGE_TEST_ROOT
$previousBridgeTestDll = $env:PIERTANOVA_BRIDGE_TEST_DLL
$resolvedTestRoot = $null

function Restore-EnvironmentVariable([string]$Name, [AllowNull()][string]$Value) {
    if ($null -eq $Value) {
        Remove-Item "Env:$Name" -ErrorAction SilentlyContinue
    } else {
        Set-Item "Env:$Name" $Value
    }
}

try {
    if (Test-Path -LiteralPath $testRoot) {
        throw "The unique bridge-test root already exists: $testRoot"
    }
    New-Item -ItemType Directory -Path $testRoot | Out-Null
    $resolvedTestRoot = (Resolve-Path -LiteralPath $testRoot).Path
    $resolvedTempDirectory = (Resolve-Path -LiteralPath $tempDirectory).Path
    if ((Split-Path -Parent $resolvedTestRoot) -ine $resolvedTempDirectory -or
        (Split-Path -Leaf $resolvedTestRoot) -notlike "piertanova-flutter-tests-$PID-*") {
        throw "Resolved bridge-test root escaped its unique temporary directory: $resolvedTestRoot"
    }
    New-Item -ItemType Directory -Path $testDataDir | Out-Null

    Write-Host "[Piertanova Test] Checking the production bridge boundary..." -ForegroundColor Cyan
    & (Join-Path $ScriptDir "check_bridge_boundary.ps1")

    Write-Host "[Piertanova Test] Checking bridge boundary fixtures..." -ForegroundColor Cyan
    & (Join-Path $ScriptDir "tests\bridge_boundary_fixtures.ps1")

    $generatorVersion = (flutter_rust_bridge_codegen --version).Trim()
    if ($LASTEXITCODE -ne 0 -or $generatorVersion -ne "flutter_rust_bridge_codegen $requiredBridgeVersion") {
        throw "Expected flutter_rust_bridge_codegen $requiredBridgeVersion; found '$generatorVersion'."
    }

    Write-Host "[Piertanova Test] Generating Flutter Rust Bridge bindings..." -ForegroundColor Cyan
    Push-Location $ProjectRoot
    try {
        flutter_rust_bridge_codegen generate --config-file flutter_rust_bridge.yaml
        if ($LASTEXITCODE -ne 0) { throw "Flutter Rust Bridge code generation failed" }
    } finally {
        Pop-Location
    }

    Write-Host "[Piertanova Test] Building a bridge-test DLL with isolated feature provenance..." -ForegroundColor Cyan
    Push-Location (Join-Path $ProjectRoot "rust")
    try {
        cargo build --locked --release -p piertanova-api --features bridge-test-support --target-dir $testTargetDir
        if ($LASTEXITCODE -ne 0) { throw "Rust API bridge-test build failed" }
    } finally {
        Pop-Location
    }

    $testDll = Join-Path $testTargetDir "release\piertanova_api.dll"
    if (-not (Test-Path -LiteralPath $testDll -PathType Leaf)) {
        throw "Bridge-test DLL was not produced at the isolated target path: $testDll"
    }

    # The DLL lives under a unique target directory and is selected explicitly
    # by the native smoke test. Normal release artifacts are never candidates.
    $env:PIERTANOVA_TEST_DATA_DIR = $testDataDir
    $env:PIERTANOVA_BRIDGE_TEST_ROOT = $resolvedTestRoot
    $env:PIERTANOVA_BRIDGE_TEST_DLL = (Resolve-Path -LiteralPath $testDll).Path

    Write-Host "[Piertanova Test] Running Flutter tests against the isolated bridge-test DLL..." -ForegroundColor Cyan
    Push-Location (Join-Path $ProjectRoot "flutter")
    try {
        flutter test
        if ($LASTEXITCODE -ne 0) { throw "Flutter tests failed" }
    } finally {
        Pop-Location
    }

    Write-Host "[Piertanova Test] Flutter tests passed." -ForegroundColor Green
} finally {
    Restore-EnvironmentVariable "PIERTANOVA_TEST_DATA_DIR" $previousTestDataDir
    Restore-EnvironmentVariable "PIERTANOVA_BRIDGE_TEST_ROOT" $previousBridgeTestRoot
    Restore-EnvironmentVariable "PIERTANOVA_BRIDGE_TEST_DLL" $previousBridgeTestDll

    if ($null -ne $resolvedTestRoot) {
        $resolvedTempRoot = (Resolve-Path -LiteralPath $tempDirectory).Path
        $resolvedParent = Split-Path -Parent $resolvedTestRoot
        if ($resolvedParent -ieq $resolvedTempRoot -and (Split-Path -Leaf $resolvedTestRoot) -like "piertanova-flutter-tests-$PID-*") {
            $currentRoot = Get-Item -LiteralPath $resolvedTestRoot -Force -ErrorAction SilentlyContinue
            if ($null -ne $currentRoot -and
                ($currentRoot.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -eq 0 -and
                (Resolve-Path -LiteralPath $resolvedTestRoot).Path -ieq $resolvedTestRoot) {
                Remove-Item -LiteralPath $resolvedTestRoot -Recurse -Force
            }
        }
    }
}
