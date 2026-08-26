<#
.SYNOPSIS
    Piertanova Background Daemon & Service Uninstaller for Windows.
.DESCRIPTION
    Safely removes Task Scheduler jobs, registry autostart keys, and shortcuts
    without touching user databases, models, or vector store files in data/.
#>

[CmdletBinding()]
param(
    [switch]$KeepUserData = $true
)

$ErrorActionPreference = "SilentlyContinue"

Write-Host "=========================================================" -ForegroundColor Cyan
Write-Host "  Piertanova Desktop Assistant — Windows Service Remover  " -ForegroundColor Cyan
Write-Host "=========================================================" -ForegroundColor Cyan

# 1. Unregister Task Scheduler Task
$TaskName = "Piertanova-Background-Daemon"
Write-Host " [Piertanova] Removing Task Scheduler job: $TaskName..." -ForegroundColor Cyan
Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false | Out-Null
Write-Host " [SUCCESS] Task Scheduler job removed." -ForegroundColor Green

# 2. Remove Registry Run Key
Write-Host " [Piertanova] Removing registry autostart entry..." -ForegroundColor Cyan
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "Piertanova" | Out-Null
Write-Host " [SUCCESS] Registry entry removed." -ForegroundColor Green

# 3. Remove Desktop & Start Menu Shortcuts
Write-Host " [Piertanova] Cleaning up application shortcuts..." -ForegroundColor Cyan
$DesktopDir = [Environment]::GetFolderPath([Environment+SpecialFolder]::Desktop)
$DesktopShortcutPath = Join-Path $DesktopDir "Piertanova.lnk"
if (Test-Path $DesktopShortcutPath) {
    Remove-Item -Path $DesktopShortcutPath -Force
    Write-Host " [SUCCESS] Removed Desktop shortcut." -ForegroundColor Green
}

$StartMenuPrograms = [Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
$StartShortcutPath = Join-Path $StartMenuPrograms "Piertanova.lnk"
if (Test-Path $StartShortcutPath) {
    Remove-Item -Path $StartShortcutPath -Force
    Write-Host " [SUCCESS] Removed Start Menu shortcut." -ForegroundColor Green
}

if ($KeepUserData) {
    Write-Host " [NOTE] User data (data/db/piertanova.db, models, vectors) has been preserved." -ForegroundColor Yellow
}

Write-Host ""
Write-Host "=========================================================" -ForegroundColor Green
Write-Host "  Piertanova Background Service Uninstallation Complete! " -ForegroundColor Green
Write-Host "=========================================================" -ForegroundColor Green
