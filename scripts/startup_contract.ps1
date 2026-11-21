Set-StrictMode -Version Latest

$script:PivonRunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$script:PivonRunValue = 'Pivon'
$script:PivonLegacyTaskName = 'Pivon-Background-Daemon'

function Get-PivonTaskName {
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if ([string]::IsNullOrWhiteSpace($sid)) {
        throw 'Could not resolve the current Windows user SID for the per-user startup task.'
    }
    return "Pivon-Logon-$sid"
}

function Resolve-PivonGuiExecutable {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$InstallRoot,
        [scriptblock]$PathExists = { param($Path) Test-Path -LiteralPath $Path -PathType Leaf }
    )

    $root = [System.IO.Path]::GetFullPath($InstallRoot)
    $portable = Join-Path $root 'pivon.exe'
    if (& $PathExists $portable) {
        return [System.IO.Path]::GetFullPath($portable)
    }

    # Documented development fallback: the Cargo desktop app outputs.
    foreach ($configuration in @('release', 'debug')) {
        $candidate = Join-Path $root "rust\target\$configuration\pivon.exe"
        if (& $PathExists $candidate) {
            return [System.IO.Path]::GetFullPath($candidate)
        }
    }

    throw "Pivon GUI executable was not found in portable root '$root' or its documented Cargo development outputs. Build or install the GUI before enabling startup."
}

function ConvertTo-PivonRunCommand {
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

function Test-PivonTaskMatches {
    param(
        [AllowNull()]$Task,
        [Parameter(Mandatory)][string]$ExecutablePath,
        [Parameter(Mandatory)][string]$InstallRoot,
        [bool]$StartMinimized = $true
    )

    if ($null -eq $Task) { return $false }
    $expectedArguments = if ($StartMinimized) { '--minimized' } else { '' }
    $currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $taskSid = Resolve-PivonSid ([string]$Task.UserId)
    return (
        $Task.Execute -eq $ExecutablePath -and
        ([string]$Task.Arguments).Trim() -eq $expectedArguments -and
        $Task.WorkingDirectory -eq $InstallRoot -and
        $Task.HasLogonTrigger -eq $true -and
        $taskSid -eq $currentSid
    )
}

function Resolve-PivonSid {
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

function Test-PivonLegacyTaskOwnedByCurrentUser {
    param([AllowNull()]$Task)

    if ($null -eq $Task -or [string]::IsNullOrWhiteSpace([string]$Task.UserId)) {
        return $false
    }
    $currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $ownerSid = Resolve-PivonSid ([string]$Task.UserId)
    $executableName = [System.IO.Path]::GetFileName([string]$Task.Execute)
    return $ownerSid -eq $currentSid -and
        $executableName -in @('pivon.exe', 'pivon-cli.exe')
}

function Test-PivonRunValueOwnedByCurrentUser {
    param([AllowNull()][string]$Command)

    if ([string]::IsNullOrWhiteSpace($Command)) { return $false }
    $match = [regex]::Match($Command, '^\s*"([^"]+)"(?:\s|$)')
    if (-not $match.Success) {
        $match = [regex]::Match($Command, '^\s*([^\s]+)(?:\s|$)')
    }
    if (-not $match.Success) { return $false }
    $executableName = [System.IO.Path]::GetFileName($match.Groups[1].Value)
    return $executableName -in @('pivon.exe', 'pivon-cli.exe')
}

function Invoke-PivonStartupInstall {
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
    $taskName = Get-PivonTaskName
    if ($Mechanism -eq 'Registry') {
        $currentTask = & $TaskGet $taskName
        $legacyTask = & $TaskGet $script:PivonLegacyTaskName
        $current = & $RegistryGet $script:PivonRunValue
        if ($null -ne $currentTask -and -not (Test-PivonLegacyTaskOwnedByCurrentUser $currentTask)) {
            throw "Startup task '$taskName' exists but is not an app-owned Pivon task. It was left unchanged."
        }
        if ($null -ne $current -and -not (Test-PivonRunValueOwnedByCurrentUser ([string]$current))) {
            throw "Run value '$($script:PivonRunValue)' exists but does not point to a Pivon executable. It was left unchanged."
        }
        if ($null -ne $currentTask) { & $TaskRemove $taskName }
        if (Test-PivonLegacyTaskOwnedByCurrentUser $legacyTask) {
            & $TaskRemove $script:PivonLegacyTaskName
        }
        $desired = ConvertTo-PivonRunCommand -ExecutablePath $exe -StartMinimized $StartMinimized
        if ($current -cne $desired) {
            & $RegistrySet $script:PivonRunValue $desired
        }
        return
    }

    $currentTask = & $TaskGet $taskName
    $legacyTask = & $TaskGet $script:PivonLegacyTaskName
    $runValue = & $RegistryGet $script:PivonRunValue
    if ($null -ne $currentTask -and -not (Test-PivonLegacyTaskOwnedByCurrentUser $currentTask)) {
        throw "Startup task '$taskName' exists but is not an app-owned Pivon task. It was left unchanged."
    }
    if ($null -ne $runValue -and -not (Test-PivonRunValueOwnedByCurrentUser ([string]$runValue))) {
        throw "Run value '$($script:PivonRunValue)' exists but does not point to a Pivon executable. It was left unchanged."
    }
    if (Test-PivonLegacyTaskOwnedByCurrentUser $legacyTask) {
        & $TaskRemove $script:PivonLegacyTaskName
    }
    if ($null -ne $runValue) {
        & $RegistryRemove $script:PivonRunValue
    }
    if (-not (Test-PivonTaskMatches -Task $currentTask -ExecutablePath $exe -InstallRoot $root -StartMinimized $StartMinimized)) {
        & $TaskSet $taskName $exe $(if ($StartMinimized) { '--minimized' } else { '' }) $root
    }
}

function Invoke-PivonStartupUninstall {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][scriptblock]$RegistryGet,
        [Parameter(Mandatory)][scriptblock]$RegistryRemove,
        [Parameter(Mandatory)][scriptblock]$TaskGet,
        [Parameter(Mandatory)][scriptblock]$TaskRemove
    )

    $runValue = & $RegistryGet $script:PivonRunValue
    if ($null -ne $runValue -and (Test-PivonRunValueOwnedByCurrentUser ([string]$runValue))) {
        & $RegistryRemove $script:PivonRunValue
    }
    $taskName = Get-PivonTaskName
    $currentTask = & $TaskGet $taskName
    if ($null -ne $currentTask -and (Test-PivonLegacyTaskOwnedByCurrentUser $currentTask)) {
        & $TaskRemove $taskName
    }
    $legacyTask = & $TaskGet $script:PivonLegacyTaskName
    if (Test-PivonLegacyTaskOwnedByCurrentUser $legacyTask) {
        & $TaskRemove $script:PivonLegacyTaskName
    }
}

function New-PivonWindowsStartupOperations {
    [CmdletBinding()]
    param()

    $registryGet = {
        param($Name)
        try { Get-ItemPropertyValue -LiteralPath $script:PivonRunKey -Name $Name -ErrorAction Stop }
        catch {
            if ($_.CategoryInfo.Category -in @('ObjectNotFound', 'PropertyNotFound')) {
                return $null
            }
            throw
        }
    }.GetNewClosure()
    $registrySet = {
        param($Name, $Value)
        if (-not (Test-Path -LiteralPath $script:PivonRunKey)) {
            New-Item -Path $script:PivonRunKey -Force | Out-Null
        }
        New-ItemProperty -LiteralPath $script:PivonRunKey -Name $Name -Value $Value -PropertyType String -Force | Out-Null
    }.GetNewClosure()
    $registryRemove = {
        param($Name)
        Remove-ItemProperty -LiteralPath $script:PivonRunKey -Name $Name -ErrorAction Stop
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
        Register-ScheduledTask -TaskName $Name -Action $action -Trigger $trigger -Principal $principal -Description 'Pivon logon startup task' -Force | Out-Null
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
