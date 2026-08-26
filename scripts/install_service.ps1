<#
.SYNOPSIS
    Piertanova Background Daemon & Service Installer for Windows.
.DESCRIPTION
    Registers Piertanova in Windows Task Scheduler and startup registry to run minimized
    on boot with sub-10ms VRAM recovery, background telemetry watchdog, and global hotkey.
#>

[CmdletBinding()]
param(
    [switch]$TaskScheduler = $true,
    [switch]$RegistryAutostart = $true,
    [switch]$CreateShortcuts = $true,
    [string]$InstallDir = ""
)

$ErrorActionPreference = "Stop"

function Write-TechStep {
    param([string]$Message, [string]$Color = "Cyan")
    Write-Host " [Piertanova] $Message" -ForegroundColor $Color
}

function Write-TechSuccess {
    param([string]$Message)
    Write-Host " [SUCCESS] $Message" -ForegroundColor Green
}

function Write-TechWarn {
    param([string]$Message)
    Write-Host " [WARNING] $Message" -ForegroundColor Yellow
}

Write-Host "=========================================================" -ForegroundColor Cyan
Write-Host "  Piertanova Desktop Assistant — Windows Service Installer" -ForegroundColor Cyan
Write-Host "=========================================================" -ForegroundColor Cyan

# 1. Resolve Application Root Directory
if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
    $InstallDir = (Resolve-Path (Join-Path $ScriptDir "..")).Path
}

Write-TechStep "Resolved installation directory: $InstallDir"

# Check for release or debug binary
$FlutterExe = Join-Path $InstallDir "flutter\build\windows\x64\runner\Release\piertanova.exe"
if (-not (Test-Path $FlutterExe)) {
    $FlutterExe = Join-Path $InstallDir "flutter\build\windows\x64\runner\Debug\piertanova.exe"
}
$CliExe = Join-Path $InstallDir "rust\target\release\piertanova-cli.exe"
if (-not (Test-Path $CliExe)) {
    $CliExe = Join-Path $InstallDir "rust\target\debug\piertanova-cli.exe"
}

# 2. Validate Runtime Prerequisites
Write-TechStep "Verifying runtime prerequisites..."
$LlamaServer = Join-Path $InstallDir "bin\llama\llama-server.exe"
if (Test-Path $LlamaServer) {
    Write-TechSuccess "Found llama-server.exe runtime in bin/llama/"
} else {
    Write-TechWarn "llama-server.exe not found at $LlamaServer (Download b10615 CUDA binary before starting)"
}

$ModelsDir = Join-Path $InstallDir "data\models"
if (-not (Test-Path $ModelsDir)) {
    New-Item -ItemType Directory -Path $ModelsDir -Force | Out-Null
}

# 3. Register Task Scheduler Entry (Logon trigger with --minimized)
if ($TaskScheduler) {
    Write-TechStep "Configuring Windows Task Scheduler background job..."
    $TaskName = "Piertanova-Background-Daemon"
    
    # Determine target executable to launch
    $TargetExe = if (Test-Path $FlutterExe) { $FlutterExe } else { $CliExe }
    
    if (Test-Path $TargetExe) {
        $Action = New-ScheduledTaskAction -Execute $TargetExe -Argument "--minimized" -WorkingDirectory $InstallDir
        $Trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
        $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Days 365) -Priority 4
        
        # Register or update task
        Register-ScheduledTask -TaskName $TaskName -Action $Action -Trigger $Trigger -Settings $Settings -Description "Piertanova Privacy-First Local AI Assistant Background Daemon" -Force | Out-Null
        Write-TechSuccess "Registered Task Scheduler job: '$TaskName' (Trigger: On Logon, Args: --minimized)"
    } else {
        Write-TechWarn "Executable not yet compiled. Run 'scripts/build_release.ps1' first to produce release binaries."
    }
}

# 4. Configure Registry Run Key
if ($RegistryAutostart) {
    Write-TechStep "Updating Current User Run registry key..."
    $RegPath = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
    $TargetExe = if (Test-Path $FlutterExe) { $FlutterExe } else { $CliExe }
    
    if (Test-Path $TargetExe) {
        $RunCmd = "`"$TargetExe`" --minimized"
        Set-ItemProperty -Path $RegPath -Name "Piertanova" -Value $RunCmd
        Write-TechSuccess "Configured registry autostart: HKCU\...\Run\Piertanova -> $RunCmd"
    }
}

# 5. Create Desktop & Start Menu Shortcuts
if ($CreateShortcuts) {
    Write-TechStep "Creating application shortcuts..."
    $WScriptShell = New-Object -ComObject WScript.Shell
    $TargetExe = if (Test-Path $FlutterExe) { $FlutterExe } else { $CliExe }
    
    if (Test-Path $TargetExe) {
        # Desktop Shortcut
        $DesktopDir = [Environment]::GetFolderPath([Environment+SpecialFolder]::Desktop)
        $DesktopShortcutPath = Join-Path $DesktopDir "Piertanova.lnk"
        $Shortcut = $WScriptShell.CreateShortcut($DesktopShortcutPath)
        $Shortcut.TargetPath = $TargetExe
        $Shortcut.WorkingDirectory = $InstallDir
        $Shortcut.Description = "Piertanova Local AI Assistant"
        $Shortcut.Save()
        Write-TechSuccess "Created Desktop shortcut: $DesktopShortcutPath"
        
        # Start Menu Shortcut
        $StartMenuPrograms = [Environment]::GetFolderPath([Environment+SpecialFolder]::Programs)
        $StartShortcutPath = Join-Path $StartMenuPrograms "Piertanova.lnk"
        $StartShortcut = $WScriptShell.CreateShortcut($StartShortcutPath)
        $StartShortcut.TargetPath = $TargetExe
        $StartShortcut.WorkingDirectory = $InstallDir
        $StartShortcut.Description = "Piertanova Local AI Assistant"
        $StartShortcut.Save()
        Write-TechSuccess "Created Start Menu shortcut: $StartShortcutPath"
    }
}

Write-Host ""
Write-Host "=========================================================" -ForegroundColor Green
Write-Host "  Piertanova Background Service Installation Complete!   " -ForegroundColor Green
Write-Host "=========================================================" -ForegroundColor Green
