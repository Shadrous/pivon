<#
.SYNOPSIS
    Disable Piertanova logon startup for the current Windows user.
.DESCRIPTION
    Removes only Piertanova's named Run value and named logon task. Repeated
    calls are safe. User settings, databases, models, vectors, and logs remain.
#>

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'startup_contract.ps1')
$Operations = New-PiertanovaWindowsStartupOperations

Invoke-PiertanovaStartupUninstall `
    -RegistryGet $Operations.RegistryGet `
    -RegistryRemove $Operations.RegistryRemove `
    -TaskGet $Operations.TaskGet `
    -TaskRemove $Operations.TaskRemove

Write-Host 'App-owned Piertanova logon startup entries are removed; unrelated entries and user data were preserved.'
