Set-StrictMode -Version Latest

$script:PiertanovaRunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$script:PiertanovaRunValue = 'Piertanova'
$script:PiertanovaLegacyTaskName = 'Piertanova-Background-Daemon'

function Get-PiertanovaTaskName {
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if ([string]::IsNullOrWhiteSpace($sid)) {
        throw 'Could not resolve the current Windows user SID for the per-user startup task.'
    }
    return "Piertanova-Logon-$sid"
}

function Resolve-PiertanovaGuiExecutable {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$InstallRoot,
        [scriptblock]$PathExists = { param($Path) Test-Path -LiteralPath $Path -PathType Leaf }
    )

    $root = [System.IO.Path]::GetFullPath($InstallRoot)
    $portable = Join-Path $root 'piertanova.exe'
    if (& $PathExists $portable) {
        return [System.IO.Path]::GetFullPath($portable)
    }

    # Documented development fallback: the Flutter Windows runner outputs.
    foreach ($configuration in @('Release', 'Debug')) {
        $candidate = Join-Path $root "flutter\build\windows\x64\runner\$configuration\piertanova.exe"
        if (& $PathExists $candidate) {
            return [System.IO.Path]::GetFullPath($candidate)
        }
    }

    throw "Piertanova GUI executable was not found in portable root '$root' or its documented Flutter development outputs. Build or install the GUI before enabling startup."
}

function ConvertTo-PiertanovaRunCommand {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ExecutablePath,
        [bool]$StartMinimized = $true
    )

    if ($ExecutablePath.Contains('"')) {
        throw 'An executable path cannot contain a double quote.'
    }
    $command = '"' + $ExecutablePath + '"'
    if ($StartMinimized) {
        $command += ' --minimized'
    }
    return $command
}

function Test-PiertanovaTaskMatches {
    param(
        [AllowNull()]$Task,
        [Parameter(Mandatory)][string]$ExecutablePath,
        [Parameter(Mandatory)][string]$InstallRoot,
        [bool]$StartMinimized = $true
    )

    if ($null -eq $Task) { return $false }
    $expectedArguments = if ($StartMinimized) { '--minimized' } else { '' }
    $currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $taskSid = Resolve-PiertanovaSid ([string]$Task.UserId)
    return (
        $Task.Execute -eq $ExecutablePath -and
        ([string]$Task.Arguments).Trim() -eq $expectedArguments -and
        $Task.WorkingDirectory -eq $InstallRoot -and
        $Task.HasLogonTrigger -eq $true -and
        $taskSid -eq $currentSid
    )
}

function Resolve-PiertanovaSid {
    param([AllowNull()][string]$Identity)

    if ([string]::IsNullOrWhiteSpace($Identity)) { return $null }
    if ($Identity -match '^S-1-') { return $Identity }
    try {
        $account = [System.Security.Principal.NTAccount]::new($Identity)
        return $account.Translate([System.Security.Principal.SecurityIdentifier]).Value
    } catch {
        return $null
    }
}

function Test-PiertanovaLegacyTaskOwnedByCurrentUser {
    param([AllowNull()]$Task)

    if ($null -eq $Task -or [string]::IsNullOrWhiteSpace([string]$Task.UserId)) {
        return $false
    }
    $currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $ownerSid = Resolve-PiertanovaSid ([string]$Task.UserId)
    $executableName = [System.IO.Path]::GetFileName([string]$Task.Execute)
    return $ownerSid -eq $currentSid -and
        $executableName -in @('piertanova.exe', 'piertanova-cli.exe')
}

function Test-PiertanovaRunValueOwnedByCurrentUser {
    param([AllowNull()][string]$Command)

    if ([string]::IsNullOrWhiteSpace($Command)) { return $false }
    $match = [regex]::Match($Command, '^\s*"([^"]+)"(?:\s|$)')
    if (-not $match.Success) {
        $match = [regex]::Match($Command, '^\s*([^\s]+)(?:\s|$)')
    }
    if (-not $match.Success) { return $false }
    $executableName = [System.IO.Path]::GetFileName($match.Groups[1].Value)
    return $executableName -in @('piertanova.exe', 'piertanova-cli.exe')
}

function Invoke-PiertanovaStartupInstall {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][ValidateSet('Registry', 'TaskScheduler')][string]$Mechanism,
        [Parameter(Mandatory)][string]$ExecutablePath,
        [Parameter(Mandatory)][string]$InstallRoot,
        [bool]$StartMinimized = $true,
        [Parameter(Mandatory)][scriptblock]$RegistryGet,
        [Parameter(Mandatory)][scriptblock]$RegistrySet,
        [Parameter(Mandatory)][scriptblock]$RegistryRemove,
        [Parameter(Mandatory)][scriptblock]$TaskGet,
        [Parameter(Mandatory)][scriptblock]$TaskSet,
        [Parameter(Mandatory)][scriptblock]$TaskRemove
    )

    $root = [System.IO.Path]::GetFullPath($InstallRoot)
    $exe = [System.IO.Path]::GetFullPath($ExecutablePath)
    $taskName = Get-PiertanovaTaskName
    if ($Mechanism -eq 'Registry') {
        $currentTask = & $TaskGet $taskName
        $legacyTask = & $TaskGet $script:PiertanovaLegacyTaskName
        $current = & $RegistryGet $script:PiertanovaRunValue
        if ($null -ne $currentTask -and -not (Test-PiertanovaLegacyTaskOwnedByCurrentUser $currentTask)) {
            throw "Startup task '$taskName' exists but is not an app-owned Piertanova task. It was left unchanged."
        }
        if ($null -ne $current -and -not (Test-PiertanovaRunValueOwnedByCurrentUser ([string]$current))) {
            throw "Run value '$($script:PiertanovaRunValue)' exists but does not point to a Piertanova executable. It was left unchanged."
        }
        if ($null -ne $currentTask) { & $TaskRemove $taskName }
        if (Test-PiertanovaLegacyTaskOwnedByCurrentUser $legacyTask) {
            & $TaskRemove $script:PiertanovaLegacyTaskName
        }
        $desired = ConvertTo-PiertanovaRunCommand -ExecutablePath $exe -StartMinimized $StartMinimized
        if ($current -cne $desired) {
            & $RegistrySet $script:PiertanovaRunValue $desired
        }
        return
    }

    $currentTask = & $TaskGet $taskName
    $legacyTask = & $TaskGet $script:PiertanovaLegacyTaskName
    $runValue = & $RegistryGet $script:PiertanovaRunValue
    if ($null -ne $currentTask -and -not (Test-PiertanovaLegacyTaskOwnedByCurrentUser $currentTask)) {
        throw "Startup task '$taskName' exists but is not an app-owned Piertanova task. It was left unchanged."
    }
    if ($null -ne $runValue -and -not (Test-PiertanovaRunValueOwnedByCurrentUser ([string]$runValue))) {
        throw "Run value '$($script:PiertanovaRunValue)' exists but does not point to a Piertanova executable. It was left unchanged."
    }
    if (Test-PiertanovaLegacyTaskOwnedByCurrentUser $legacyTask) {
        & $TaskRemove $script:PiertanovaLegacyTaskName
    }
    if ($null -ne $runValue) {
        & $RegistryRemove $script:PiertanovaRunValue
    }
    if (-not (Test-PiertanovaTaskMatches -Task $currentTask -ExecutablePath $exe -InstallRoot $root -StartMinimized $StartMinimized)) {
        & $TaskSet $taskName $exe $(if ($StartMinimized) { '--minimized' } else { '' }) $root
    }
}

function Invoke-PiertanovaStartupUninstall {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][scriptblock]$RegistryGet,
        [Parameter(Mandatory)][scriptblock]$RegistryRemove,
        [Parameter(Mandatory)][scriptblock]$TaskGet,
        [Parameter(Mandatory)][scriptblock]$TaskRemove
    )

    $runValue = & $RegistryGet $script:PiertanovaRunValue
    if ($null -ne $runValue -and (Test-PiertanovaRunValueOwnedByCurrentUser ([string]$runValue))) {
        & $RegistryRemove $script:PiertanovaRunValue
    }
    $taskName = Get-PiertanovaTaskName
    $currentTask = & $TaskGet $taskName
    if ($null -ne $currentTask -and (Test-PiertanovaLegacyTaskOwnedByCurrentUser $currentTask)) {
        & $TaskRemove $taskName
    }
    $legacyTask = & $TaskGet $script:PiertanovaLegacyTaskName
    if (Test-PiertanovaLegacyTaskOwnedByCurrentUser $legacyTask) {
        & $TaskRemove $script:PiertanovaLegacyTaskName
    }
}

function New-PiertanovaWindowsStartupOperations {
    [CmdletBinding()]
    param()

    $registryGet = {
        param($Name)
        try { Get-ItemPropertyValue -LiteralPath $script:PiertanovaRunKey -Name $Name -ErrorAction Stop }
        catch {
            if ($_.CategoryInfo.Category -in @('ObjectNotFound', 'PropertyNotFound')) {
                return $null
            }
            throw
        }
    }.GetNewClosure()
    $registrySet = {
        param($Name, $Value)
        if (-not (Test-Path -LiteralPath $script:PiertanovaRunKey)) {
            New-Item -Path $script:PiertanovaRunKey -Force | Out-Null
        }
        New-ItemProperty -LiteralPath $script:PiertanovaRunKey -Name $Name -Value $Value -PropertyType String -Force | Out-Null
    }.GetNewClosure()
    $registryRemove = {
        param($Name)
        Remove-ItemProperty -LiteralPath $script:PiertanovaRunKey -Name $Name -ErrorAction Stop
    }.GetNewClosure()

    $taskGet = {
        param($Name)
        try {
            $task = Get-ScheduledTask -TaskName $Name -ErrorAction Stop
        } catch {
            if ($_.CategoryInfo.Category -eq 'ObjectNotFound') { return $null }
            throw
        }
        if ($null -eq $task) { return $null }
        $action = @($task.Actions) | Select-Object -First 1
        [pscustomobject]@{
            Execute = $action.Execute
            Arguments = [string]$action.Arguments
            WorkingDirectory = [string]$action.WorkingDirectory
            HasLogonTrigger = @($task.Triggers | Where-Object { $_.CimClass.CimClassName -eq 'MSFT_TaskLogonTrigger' }).Count -gt 0
            UserId = [string]$task.Principal.UserId
        }
    }.GetNewClosure()
    $taskSet = {
        param($Name, $Executable, $Arguments, $WorkingDirectory)
        $action = New-ScheduledTaskAction -Execute $Executable -Argument $Arguments -WorkingDirectory $WorkingDirectory
        $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $trigger = New-ScheduledTaskTrigger -AtLogOn -User $sid
        $principal = New-ScheduledTaskPrincipal -UserId $sid -LogonType InteractiveToken -RunLevel Limited
        Register-ScheduledTask -TaskName $Name -Action $action -Trigger $trigger -Principal $principal -Description 'Piertanova logon startup task' -Force | Out-Null
    }.GetNewClosure()
    $taskRemove = {
        param($Name)
        Unregister-ScheduledTask -TaskName $Name -Confirm:$false -ErrorAction Stop | Out-Null
    }.GetNewClosure()

    return @{
        RegistryGet = $registryGet
        RegistrySet = $registrySet
        RegistryRemove = $registryRemove
        TaskGet = $taskGet
        TaskSet = $taskSet
        TaskRemove = $taskRemove
    }
}
