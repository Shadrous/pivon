<#
.SYNOPSIS
    Piertanova MSIX Packaging & Code Signing Pipeline for Windows.
.DESCRIPTION
    Packages the release bundle into an .msix container using MakeAppx.exe or MSIX tools,
    and signs the package using signtool.exe (supporting custom .pfx or self-signed dev certs).
#>

[CmdletBinding()]
param(
    [string]$Version = "0.5.0",
    [string]$BundleDir = "",
    [string]$OutputDir = "dist",
    [string]$PfxPath = "",
    [string]$PfxPassword = "",
    [switch]$CreateDevCert = $true,
    [string]$Publisher = "CN=PiertanovaDev, O=Piertanova, C=US"
)

$ErrorActionPreference = "Stop"

function Write-TechStep {
    param([string]$Message)
    Write-Host " [Piertanova MSIX] $Message" -ForegroundColor Cyan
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

if ([string]::IsNullOrWhiteSpace($BundleDir)) {
    $BundleDir = Join-Path $ProjectRoot "$OutputDir\Piertanova-v$Version-win-x64"
}

if (-not (Test-Path $BundleDir)) {
    Write-TechWarn "Release bundle not found at '$BundleDir'."
    Write-TechStep "Run 'scripts/build_release.ps1' first to assemble the release bundle."
    return
}

$MsixFileName = "Piertanova-v$Version-x64.msix"
$MsixPath = Join-Path (Join-Path $ProjectRoot $OutputDir) $MsixFileName

Write-Host "=========================================================" -ForegroundColor Cyan
Write-Host "  Piertanova MSIX Packaging & Code Signing Pipeline     " -ForegroundColor Cyan
Write-Host "=========================================================" -ForegroundColor Cyan
Write-TechStep "Source Bundle: $BundleDir"
Write-TechStep "Target MSIX:   $MsixPath"

# 1. Copy AppxManifest.xml into bundle
$ManifestSrc = Join-Path $ProjectRoot "windows\packaging\AppxManifest.xml"
$ManifestDest = Join-Path $BundleDir "AppxManifest.xml"
if (Test-Path $ManifestSrc) {
    Copy-Item -Path $ManifestSrc -Destination $ManifestDest -Force
    Write-TechSuccess "Injected AppxManifest.xml into bundle."
}

# 2. Locate Windows SDK Tools (MakeAppx.exe & SignTool.exe)
function Find-WindowsSdkTool {
    param([string]$ToolName)
    $SdkBase = "C:\Program Files (x86)\Windows Kits\10\bin"
    if (Test-Path $SdkBase) {
        $Tools = Get-ChildItem -Path $SdkBase -Filter $ToolName -Recurse -File | Where-Object { $_.FullName -like "*x64*" }
        if ($Tools.Count -gt 0) {
            return $Tools[0].FullName
        }
    }
    # Check PATH
    $InPath = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($InPath) { return $InPath.Source }
    return $null
}

$MakeAppx = Find-WindowsSdkTool "MakeAppx.exe"
$SignTool = Find-WindowsSdkTool "signtool.exe"

# 3. Create MSIX Package
if ($MakeAppx -and (Test-Path $MakeAppx)) {
    Write-TechStep "Building MSIX package with MakeAppx.exe ($MakeAppx)..."
    if (Test-Path $MsixPath) { Remove-Item -Path $MsixPath -Force }
    
    & $MakeAppx pack /d $BundleDir /p $MsixPath /o
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed with exit code $LASTEXITCODE" }
    Write-TechSuccess "Successfully created MSIX package: $MsixPath"
} else {
    Write-TechWarn "MakeAppx.exe not found in Windows SDK. (Ensure Windows 10/11 SDK is installed for MSIX packaging)."
    Write-TechStep "Portable ZIP package remains fully functional in $OutputDir."
}

# 4. Code Signing via SignTool.exe
if ($SignTool -and (Test-Path $SignTool) -and (Test-Path $MsixPath)) {
    Write-TechStep "Preparing code signing..."
    
    $CertToUse = $PfxPath
    $PassToUse = $PfxPassword

    if ([string]::IsNullOrWhiteSpace($CertToUse) -and $CreateDevCert) {
        $DevCertPath = Join-Path (Join-Path $ProjectRoot $OutputDir) "PiertanovaDevCert.pfx"
        if (-not (Test-Path $DevCertPath)) {
            Write-TechStep "Generating self-signed developer certificate..."
            $SecPass = ConvertTo-SecureString "Piertanova123!" -AsPlainText -Force
            $Cert = New-SelfSignedCertificate -Type Custom -Subject $Publisher `
                -KeyUsage DigitalSignature -FriendlyName "Piertanova Dev Test Certificate" `
                -CertStoreLocation "Cert:\CurrentUser\My" `
                -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
            
            Export-PfxCertificate -Cert $Cert -FilePath $DevCertPath -Password $SecPass | Out-Null
            Write-TechSuccess "Created self-signed certificate: $DevCertPath"
        }
        $CertToUse = $DevCertPath
        $PassToUse = "Piertanova123!"
    }

    if (Test-Path $CertToUse) {
        Write-TechStep "Signing MSIX package with $CertToUse..."
        if ([string]::IsNullOrWhiteSpace($PassToUse)) {
            & $SignTool sign /fd SHA256 /a /f $CertToUse $MsixPath
        } else {
            & $SignTool sign /fd SHA256 /a /f $CertToUse /p $PassToUse $MsixPath
        }
        
        if ($LASTEXITCODE -eq 0) {
            Write-TechSuccess "MSIX package signed successfully."
        } else {
            Write-TechWarn "SignTool exited with code $LASTEXITCODE (Check certificate validity and publisher name match)."
        }
    }
} elseif (-not $SignTool) {
    Write-TechWarn "signtool.exe not found. Skipping code signing step."
}

Write-Host ""
Write-Host "=========================================================" -ForegroundColor Green
Write-Host "  Piertanova Packaging Pipeline Complete!                " -ForegroundColor Green
Write-Host "=========================================================" -ForegroundColor Green
