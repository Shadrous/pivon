<#
.SYNOPSIS
    Piertanova Production Release Build & Assembly Pipeline.
.DESCRIPTION
    Compiles Rust release workspace binaries and Flutter Windows release build,
    bundles runtime CUDA dependencies and llama-server, generates distribution
    folder and portable archive with SHA-256 checksums.
#>

[CmdletBinding()]
param(
    [string]$Version = "0.5.0",
    [string]$OutputDir = "dist",
    [switch]$SkipRust = $false,
    [switch]$SkipFlutter = $false,
    [switch]$CreateZip = $true
)

$ErrorActionPreference = "Stop"

function Write-TechStep {
    param([string]$Message)
    Write-Host " [Piertanova Pipeline] $Message" -ForegroundColor Cyan
}

function Write-TechSuccess {
    param([string]$Message)
    Write-Host " [SUCCESS] $Message" -ForegroundColor Green
}

function Write-TechWarn {
    param([string]$Message)
    Write-Host " [WARNING] $Message" -ForegroundColor Yellow
}

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectRoot = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$DistDir = Join-Path $ProjectRoot $OutputDir
$BundleName = "Piertanova-v$Version-win-x64"
$BundlePath = Join-Path $DistDir $BundleName

Write-Host "=========================================================" -ForegroundColor Cyan
Write-Host "  Piertanova Release Build Pipeline - Version $Version   " -ForegroundColor Cyan
Write-Host "=========================================================" -ForegroundColor Cyan
Write-TechStep "Target Bundle Directory: $BundlePath"

# ---------------------------------------------------------
# Step 0: Generate the Flutter Rust Bridge contract
# ---------------------------------------------------------
# The generated Dart and Rust glue must be produced before either side is
# compiled. Keeping this in the release entry point prevents a stale DLL from
# being paired with a newer generated Dart API.
Write-TechStep "Generating Flutter Rust Bridge bindings..."
Push-Location $ProjectRoot
try {
    flutter_rust_bridge_codegen generate --config-file flutter_rust_bridge.yaml
    if ($LASTEXITCODE -ne 0) { throw "Flutter Rust Bridge code generation failed" }
    Write-TechSuccess "Flutter Rust Bridge bindings are up to date."
} finally {
    Pop-Location
}

# Ensure clean destination directory
if (Test-Path $BundlePath) {
    Remove-Item -Path $BundlePath -Recurse -Force
}
New-Item -ItemType Directory -Path $BundlePath -Force | Out-Null

# ---------------------------------------------------------
# Step 1: Compile Rust Release Workspace
# ---------------------------------------------------------
if (-not $SkipRust) {
    Write-TechStep "Compiling Rust workspace in release profile..."
    Push-Location (Join-Path $ProjectRoot "rust")
    try {
        cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "Rust cargo release build failed" }
        Write-TechSuccess "Rust release workspace compilation succeeded."
    } finally {
        Pop-Location
    }
} else {
    Write-TechWarn "Skipping Rust build step (-SkipRust specified)."
}

# ---------------------------------------------------------
# Step 2: Compile Flutter Windows Release Build
# ---------------------------------------------------------
if (-not $SkipFlutter) {
    Write-TechStep "Compiling Flutter Windows release build..."
    Push-Location (Join-Path $ProjectRoot "flutter")
    try {
        flutter build windows --release
        if ($LASTEXITCODE -ne 0) { throw "Flutter release build failed" }
        Write-TechSuccess "Flutter Windows release build succeeded."
    } finally {
        Pop-Location
    }
} else {
    Write-TechWarn "Skipping Flutter build step (-SkipFlutter specified)."
}

# ---------------------------------------------------------
# Step 3: Assemble Production Bundle
# ---------------------------------------------------------
Write-TechStep "Assembling release distribution bundle..."

# Copy Flutter build artifacts
$FlutterReleaseDir = Join-Path $ProjectRoot "flutter\build\windows\x64\runner\Release"
if (Test-Path $FlutterReleaseDir) {
    Copy-Item -Path "$FlutterReleaseDir\*" -Destination $BundlePath -Recurse -Force
    Write-TechSuccess "Copied Flutter release runtime artifacts."
} else {
    Write-TechWarn "Flutter release directory not found at $FlutterReleaseDir"
}

# Copy Rust CLI binary
$RustCliExe = Join-Path $ProjectRoot "rust\target\release\piertanova-cli.exe"
if (Test-Path $RustCliExe) {
    Copy-Item -Path $RustCliExe -Destination $BundlePath -Force
    Write-TechSuccess "Bundled piertanova-cli.exe into distribution root."
}

# Copy the generated Flutter Rust Bridge library beside the GUI executable.
# RustLib.init loads this DLL from the executable directory in packaged builds.
$RustApiDll = Join-Path $ProjectRoot "rust\target\release\piertanova_api.dll"
if (Test-Path $RustApiDll) {
    Copy-Item -Path $RustApiDll -Destination $BundlePath -Force
    Write-TechSuccess "Bundled piertanova_api.dll for the generated Flutter Rust Bridge."
} else {
    Write-TechWarn "Generated Rust API DLL not found at $RustApiDll"
}

# Copy bin/llama/ runtime DLLs and llama-server.exe
$LlamaBinDir = Join-Path $ProjectRoot "bin\llama"
$DestLlamaBin = Join-Path $BundlePath "bin\llama"
if (Test-Path $LlamaBinDir) {
    New-Item -ItemType Directory -Path $DestLlamaBin -Force | Out-Null
    Copy-Item -Path "$LlamaBinDir\*" -Destination $DestLlamaBin -Recurse -Force
    Write-TechSuccess "Bundled llama-server.exe and CUDA 13.3 runtime dependencies."
}

# Copy configuration templates
$ConfigDir = Join-Path $ProjectRoot "rust\config"
$DestConfigDir = Join-Path $BundlePath "config"
if (Test-Path $ConfigDir) {
    New-Item -ItemType Directory -Path $DestConfigDir -Force | Out-Null
    Copy-Item -Path "$ConfigDir\*" -Destination $DestConfigDir -Recurse -Force
}

# Create empty runtime directories
@("data\models", "data\models\mmproj", "data\vectors", "data\db", "data\logs", "data\exports") | ForEach-Object {
    $dir = Join-Path $BundlePath $_
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}

# Copy Service Scripts into bundle
$DestScriptsDir = Join-Path $BundlePath "scripts"
New-Item -ItemType Directory -Path $DestScriptsDir -Force | Out-Null
Copy-Item -Path (Join-Path $ProjectRoot "scripts\install_service.ps1") -Destination $DestScriptsDir -Force
Copy-Item -Path (Join-Path $ProjectRoot "scripts\uninstall_service.ps1") -Destination $DestScriptsDir -Force

# ---------------------------------------------------------
# Step 4: Compute SHA-256 Checksums
# ---------------------------------------------------------
Write-TechStep "Generating SHA-256 checksum manifest..."
$ChecksumsFile = Join-Path $BundlePath "SHA256SUMS.txt"
$AllFiles = Get-ChildItem -Path $BundlePath -Recurse -File | Where-Object { $_.Name -ne "SHA256SUMS.txt" }

$ChecksumLines = foreach ($f in $AllFiles) {
    $Hash = (Get-FileHash -Path $f.FullName -Algorithm SHA256).Hash.ToLower()
    $Relative = $f.FullName.Substring($BundlePath.Length + 1).Replace('\', '/')
    "$Hash  $Relative"
}
$ChecksumLines | Out-File -FilePath $ChecksumsFile -Encoding utf8
Write-TechSuccess "Wrote checksums to $ChecksumsFile"

# ---------------------------------------------------------
# Step 5: Create Portable ZIP Archive
# ---------------------------------------------------------
if ($CreateZip) {
    $ZipPath = Join-Path $DistDir "$BundleName.zip"
    if (Test-Path $ZipPath) { Remove-Item -Path $ZipPath -Force }
    Write-TechStep "Creating compressed portable archive: $ZipPath..."
    Compress-Archive -Path "$BundlePath\*" -DestinationPath $ZipPath -CompressionLevel Optimal
    Write-TechSuccess "Created portable zip package: $ZipPath"
}

Write-Host ""
Write-Host "=========================================================" -ForegroundColor Green
Write-Host "  Piertanova Release Build Complete!                     " -ForegroundColor Green
Write-Host "  Bundle Directory: $BundlePath" -ForegroundColor Green
Write-Host "=========================================================" -ForegroundColor Green
