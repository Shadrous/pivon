<#
.SYNOPSIS
    Disable Pivon logon startup for the current Windows user.
.DESCRIPTION
    Removes only Pivon's named Run value and named logon task. Repeated
    calls are safe. User settings, databases, models, vectors, and logs remain.
#>

[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'startup_contract.ps1')
$Operations = New-PivonWindowsStartupOperations

Invoke-PivonStartupUninstall `
    -RegistryGet $Operations.RegistryGet `
    -RegistryRemove $Operations.RegistryRemove `
    -TaskGet $Operations.TaskGet `
    -TaskRemove $Operations.TaskRemove

Write-Host 'App-owned Pivon logon startup entries are removed; unrelated entries and user data were preserved.'
