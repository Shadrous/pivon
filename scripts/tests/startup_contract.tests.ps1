$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\startup_contract.ps1')

function Assert-Equal {
    param($Expected, $Actual, [string]$Message)
    if ($Expected -cne $Actual) {
        throw "$Message (expected '$Expected', got '$Actual')"
    }
}

function Assert-True {
    param([bool]$Value, [string]$Message)
    if (-not $Value) { throw $Message }
}

$root = [System.IO.Path]::GetFullPath((Join-Path $env:TEMP 'Piertanova Portable Root'))
$portable = Join-Path $root 'piertanova.exe'
$release = Join-Path $root 'flutter\build\windows\x64\runner\Release\piertanova.exe'
$present = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
[void]$present.Add($portable)
[void]$present.Add($release)
$pathExists = { param($Path) $present.Contains($Path) }.GetNewClosure()

Assert-Equal ([System.IO.Path]::GetFullPath($portable)) (Resolve-PiertanovaGuiExecutable -InstallRoot $root -PathExists $pathExists) 'Portable root executable must win over development outputs'
[void]$present.Remove($portable)
Assert-Equal ([System.IO.Path]::GetFullPath($release)) (Resolve-PiertanovaGuiExecutable -InstallRoot $root -PathExists $pathExists) 'Release development output should be the first documented fallback'
Assert-Equal ('"' + $portable + '" --minimized') (ConvertTo-PiertanovaRunCommand -ExecutablePath $portable) 'Run command must quote paths containing spaces and route --minimized'
Assert-Equal ('"' + $portable + '"') (ConvertTo-PiertanovaRunCommand -ExecutablePath $portable -StartMinimized $false) 'Normal launch must omit --minimized'

$state = @{
    Registry = @{}
    Tasks = @{}
    RegistryWrites = 0
    RegistryRemoves = 0
    TaskWrites = 0
    TaskRemoves = 0
}
$currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$registryGet = { param($Name) $state.Registry[$Name] }.GetNewClosure()
$registrySet = { param($Name, $Value) $state.Registry[$Name] = $Value; $state.RegistryWrites++ }.GetNewClosure()
$registryRemove = { param($Name) [void]$state.Registry.Remove($Name); $state.RegistryRemoves++ }.GetNewClosure()
$taskGet = { param($Name) $state.Tasks[$Name] }.GetNewClosure()
$taskSet = {
    param($Name, $Executable, $Arguments, $WorkingDirectory)
    $state.Tasks[$Name] = [pscustomobject]@{ Execute = $Executable; Arguments = $Arguments; WorkingDirectory = $WorkingDirectory; HasLogonTrigger = $true; UserId = $currentSid }
    $state.TaskWrites++
}.GetNewClosure()
$taskRemove = { param($Name) [void]$state.Tasks.Remove($Name); $state.TaskRemoves++ }.GetNewClosure()
$ops = @{
    RegistryGet = $registryGet; RegistrySet = $registrySet; RegistryRemove = $registryRemove
    TaskGet = $taskGet; TaskSet = $taskSet; TaskRemove = $taskRemove
}

# Default Run-key install is idempotent and removes only the app's alternate task.
$state.Tasks['Piertanova-Background-Daemon'] = [pscustomobject]@{ Execute = (Join-Path $root 'piertanova-cli.exe'); Arguments = '--minimized'; WorkingDirectory = $root; HasLogonTrigger = $true; UserId = $currentSid }
Invoke-PiertanovaStartupInstall -Mechanism Registry -ExecutablePath $portable -InstallRoot $root @ops
Invoke-PiertanovaStartupInstall -Mechanism Registry -ExecutablePath $portable -InstallRoot $root @ops
Assert-Equal 1 $state.RegistryWrites 'Repeated registry install must write only once'
Assert-Equal 1 $state.TaskRemoves 'Registry mode must remove the competing app task once'
Assert-True ($state.Tasks.Count -eq 0) 'Registry mode must leave no competing app task'

# Explicit optional task mode is mutually exclusive and idempotent.
Invoke-PiertanovaStartupInstall -Mechanism TaskScheduler -ExecutablePath $portable -InstallRoot $root @ops
Invoke-PiertanovaStartupInstall -Mechanism TaskScheduler -ExecutablePath $portable -InstallRoot $root @ops
Assert-Equal 1 $state.TaskWrites 'Repeated matching task install must register only once'
Assert-Equal 1 $state.RegistryRemoves 'Task mode must remove the competing Run value once'
Assert-True ($null -eq $state.Registry['Piertanova']) 'Task mode must leave no competing Run value'

Invoke-PiertanovaStartupUninstall -RegistryGet $registryGet -RegistryRemove $registryRemove -TaskGet $taskGet -TaskRemove $taskRemove
Invoke-PiertanovaStartupUninstall -RegistryGet $registryGet -RegistryRemove $registryRemove -TaskGet $taskGet -TaskRemove $taskRemove
Assert-Equal 2 $state.TaskRemoves 'Uninstall removes the active app task once and stays idempotent'
Assert-Equal 1 $state.RegistryRemoves 'Repeated uninstall must not remove the absent Run value again'
$foreignTaskName = 'Piertanova-Background-Daemon'
$state.Tasks[$foreignTaskName] = [pscustomobject]@{ Execute = 'C:\\Tools\\unrelated.exe'; Arguments = ''; WorkingDirectory = $root; HasLogonTrigger = $true; UserId = 'S-1-5-21-999' }
Invoke-PiertanovaStartupUninstall -RegistryGet $registryGet -RegistryRemove $registryRemove -TaskGet $taskGet -TaskRemove $taskRemove
Assert-True ($state.Tasks.ContainsKey($foreignTaskName)) 'Uninstall must leave a same-name task owned by another user or executable'
Assert-Equal 2 $state.TaskRemoves 'Uninstall must not count foreign tasks as app-owned'

Write-Host 'Startup contract tests passed (portable selection, command routing, idempotent mutually exclusive registration, and injected uninstall).'
