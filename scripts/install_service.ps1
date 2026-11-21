<#
.SYNOPSIS
    Enable Pivon startup for the current Windows user.
.DESCRIPTION
    Registers exactly one logon mechanism. The default is the per-user Run key;
    -TaskScheduler selects an optional logon task instead. This is not a Windows
    Service. Install and uninstall never touch model or user data directories.
#>

[CmdletBinding()]
param(
    [switch]$TaskScheduler,
    [string]$InstallDir = "",
    [bool]$StartMinimized = $true
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'startup_contract.ps1')

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $InstallDir = Split-Path -Parent $PSScriptRoot
}
$InstallRoot = [System.IO.Path]::GetFullPath($InstallDir)
$Executable = Resolve-PivonGuiExecutable -InstallRoot $InstallRoot
$Operations = New-PivonWindowsStartupOperations
$Mechanism = if ($TaskScheduler) { 'TaskScheduler' } else { 'Registry' }

Invoke-PivonStartupInstall `
    -Mechanism $Mechanism `
    -ExecutablePath $Executable `
    -InstallRoot $InstallRoot `
    -StartMinimized $StartMinimized `
    -RegistryGet $Operations.RegistryGet `
    -RegistrySet $Operations.RegistrySet `
    -RegistryRemove $Operations.RegistryRemove `
    -TaskGet $Operations.TaskGet `
    -TaskSet $Operations.TaskSet `
    -TaskRemove $Operations.TaskRemove

if ($Mechanism -eq 'Registry') {
    Write-Host "Pivon startup is enabled for this user through the Run registry entry: $Executable"
} else {
    Write-Host "Pivon startup is enabled for this user through a logon scheduled task: $Executable"
}
