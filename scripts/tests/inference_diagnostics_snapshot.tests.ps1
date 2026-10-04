$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '..\inference_diagnostics_snapshot.ps1')

function Assert-Equal {
    param($Expected, $Actual, [string]$Message)
    if ($Expected -cne $Actual) { throw "$Message (expected '$Expected', got '$Actual')" }
}
function Assert-True {
    param([bool]$Value, [string]$Message)
    if (-not $Value) { throw $Message }
}

$script:FailProcesses = $false
$script:FailServices = $false
$script:FailListeners = $false
$script:ManyRows = $false
function Get-CimInstance {
    param([string]$ClassName, [string]$ErrorAction)
    if ($ClassName -eq 'Win32_Process') {
        if ($script:FailProcesses) { throw 'mock process query failure' }
        if ($script:ManyRows) {
            return @(1..130 | ForEach-Object { [pscustomobject]@{ Name = 'piertanova.exe'; ProcessId = $_; ParentProcessId = 1; CreationDate = $null; ExecutablePath = 'C:\Piertanova\piertanova.exe' } })
        }
        return @(
            [pscustomobject]@{ Name = 'piertanova.exe'; ProcessId = 101; ParentProcessId = 1; CreationDate = [DateTime]'2026-09-28T10:00:00Z'; ExecutablePath = 'C:\Piertanova\piertanova.exe' },
            [pscustomobject]@{ Name = 'piertanova-daemon.exe'; ProcessId = 111; ParentProcessId = 1; CreationDate = [DateTime]'2026-09-28T10:00:01Z'; ExecutablePath = 'C:\Piertanova\piertanova-daemon.exe' },
            [pscustomobject]@{ Name = 'llama-server.exe'; ProcessId = 202; ParentProcessId = 101; CreationDate = [DateTime]'2026-09-28T10:00:02Z'; ExecutablePath = 'C:\Piertanova\llama-server.exe' },
            [pscustomobject]@{ Name = 'python.exe'; ProcessId = 303; ParentProcessId = 1; CreationDate = $null; ExecutablePath = 'C:\Piertanova\searxng\python.exe' },
            [pscustomobject]@{ Name = 'unrelated.exe'; ProcessId = 404; ParentProcessId = 1; CreationDate = $null; ExecutablePath = 'C:\Tools\unrelated.exe' }
        )
    }
    if ($ClassName -eq 'Win32_Service') {
        if ($script:FailServices) { throw 'mock service query failure' }
        if ($script:ManyRows) {
            return @(1..130 | ForEach-Object { [pscustomobject]@{ Name = "PiertanovaSvc$_"; DisplayName = "Piertanova Service $_"; State = 'Running'; ProcessId = $_; StartMode = 'Auto' } })
        }
        return @(
            [pscustomobject]@{ Name = 'PiertanovaBackground'; DisplayName = 'Piertanova Background'; State = 'Running'; ProcessId = 202; StartMode = 'Auto' },
            [pscustomobject]@{ Name = 'UnrelatedService'; DisplayName = 'Unrelated'; State = 'Running'; ProcessId = 404; StartMode = 'Auto' }
        )
    }
    throw "unexpected CIM class $ClassName"
}
function Get-NetTCPConnection {
    param([string]$ErrorAction)
    if ($script:FailListeners) { throw 'mock listener query failure' }
    if ($script:ManyRows) {
        return @(1..130 | ForEach-Object { [pscustomobject]@{ LocalAddress = '127.0.0.1'; LocalPort = 8080; RemoteAddress = '0.0.0.0'; RemotePort = 0; State = 'Listen'; OwningProcess = $_ } })
    }
    return @(
        [pscustomobject]@{ LocalAddress = '127.0.0.1'; LocalPort = 8080; RemoteAddress = '0.0.0.0'; RemotePort = 0; State = 'Listen'; OwningProcess = 202 },
        [pscustomobject]@{ LocalAddress = '127.0.0.1'; LocalPort = 8080; RemoteAddress = '192.0.2.1'; RemotePort = 443; State = 'Established'; OwningProcess = 202 },
        [pscustomobject]@{ LocalAddress = '127.0.0.1'; LocalPort = 8888; RemoteAddress = '0.0.0.0'; RemotePort = 0; State = 'Listen'; OwningProcess = 303 },
        [pscustomobject]@{ LocalAddress = '127.0.0.1'; LocalPort = 9999; RemoteAddress = '0.0.0.0'; RemotePort = 0; State = 'Listen'; OwningProcess = 404 }
    )
}

$snapshot = Get-PiertanovaRuntimeSnapshot -Phase 'test'
Assert-True $snapshot.processes_available 'Process collection should be available'
Assert-Equal 4 $snapshot.processes.Count 'Should select app, daemon, inference server, and identifiable SearXNG process'
Assert-Equal 101 $snapshot.processes[0].pid 'Should retain process ID'
Assert-Equal 1 $snapshot.processes[0].parent_pid 'Should retain parent process ID'
Assert-True ($null -ne $snapshot.processes[0].creation_time) 'Should retain creation time'
Assert-True (-not ($snapshot.processes[0].Contains('command_line'))) 'Process rows must omit command lines'
Assert-Equal 1 $snapshot.services.Count 'Should include relevant app service rows only'
Assert-Equal 2 $snapshot.listeners.Count 'Should include known service ports and matched process listeners only'
Assert-Equal 202 $snapshot.listeners[0].owning_pid 'Listener rows should identify owner PID'

$script:FailProcesses = $true
$script:FailServices = $true
$script:FailListeners = $true
$failed = Get-PiertanovaRuntimeSnapshot -Phase 'failed-queries'
Assert-True (-not $failed.processes_available) 'Failed process query must be marked unavailable'
Assert-True ($failed.processes_error -match 'mock process query failure') 'Process query error must be retained'
Assert-True (-not $failed.services_available) 'Failed service query must be marked unavailable independently'
Assert-True (-not $failed.listeners_available) 'Failed listener query must be marked unavailable independently'
Assert-Equal 0 $failed.processes.Count 'Failed process query must not fabricate rows'
$script:FailProcesses = $false
$script:FailServices = $false
$script:FailListeners = $false
$script:ManyRows = $true
$bounded = Get-PiertanovaRuntimeSnapshot -Phase 'bounded'
Assert-Equal 128 $bounded.processes.Count 'Process capture should cap rows'
Assert-Equal 128 $bounded.services.Count 'Service capture should cap rows'
Assert-Equal 128 $bounded.listeners.Count 'Listener capture should cap rows'
Assert-True $bounded.processes_truncated 'Process cap should report truncation'
Assert-True $bounded.services_truncated 'Service cap should report truncation'
Assert-True $bounded.listeners_truncated 'Listener cap should report truncation'
$script:ManyRows = $false

# Exercise launcher wiring with local cmdlet mocks; Start-Process never starts an executable.
$launcherTemp = Join-Path $env:TEMP ('Piertanova diagnostics launcher test ' + [guid]::NewGuid().ToString('N'))
$oldLocalAppData = $env:LOCALAPPDATA
New-Item -ItemType Directory -Path $launcherTemp | Out-Null
$testExe = Join-Path $launcherTemp 'piertanova.exe'
$testApi = Join-Path $launcherTemp 'piertanova_api.dll'
Set-Content -LiteralPath $testExe -Value 'mock executable'
Set-Content -LiteralPath $testApi -Value 'mock api'
$env:LOCALAPPDATA = $launcherTemp
function Get-Process { param($Name, $ErrorAction); return $null }
function Start-Process {
    param($FilePath, $WorkingDirectory, [switch]$PassThru)
    if ($FilePath -ne $testExe) { throw 'Launcher attempted to start an unexpected executable' }
    $mock = [pscustomobject]@{ Id = 777; ExitCode = 0 }
    $mock | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { }
    return $mock
}
function Get-WinEvent { param($FilterHashtable, $ErrorAction); return @() }
function Start-Sleep { param([int]$Seconds, [int]$Milliseconds) }
$script:FailProcesses = $false
$script:FailServices = $false
$script:FailListeners = $false
try {
    . (Join-Path $PSScriptRoot '..\start_inference_diagnostics.ps1') -Executable $testExe
    $capture = Get-ChildItem -LiteralPath (Join-Path $launcherTemp 'Piertanova\diagnostics') -Directory | Select-Object -First 1
    Assert-True ($null -ne $capture) 'Launcher should create a diagnostic capture directory'
    foreach ($name in @('runtime-before-launch.json', 'runtime-after-exit-immediate.json', 'runtime-after-exit-2s.json')) {
        $snapshotPath = Join-Path $capture.FullName $name
        Assert-True (Test-Path -LiteralPath $snapshotPath) "Launcher should write $name"
    }
    $immediate = Get-Content -Raw -LiteralPath (Join-Path $capture.FullName 'runtime-after-exit-immediate.json') | ConvertFrom-Json
    $delayed = Get-Content -Raw -LiteralPath (Join-Path $capture.FullName 'runtime-after-exit-2s.json') | ConvertFrom-Json
    Assert-Equal 'immediately-after-exit' $immediate.phase 'Immediate snapshot should identify its phase'
    Assert-Equal 'after-2-second-delay' $delayed.phase 'Delayed snapshot should identify its phase'
} finally {
    $env:LOCALAPPDATA = $oldLocalAppData
    $resolvedFixture = [IO.Path]::GetFullPath($launcherTemp)
    $resolvedTempRoot = [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\') + '\'
    if (-not $resolvedFixture.StartsWith($resolvedTempRoot, [StringComparison]::OrdinalIgnoreCase) -or
        [IO.Path]::GetFileName($resolvedFixture) -notmatch '^Piertanova diagnostics launcher test [a-f0-9]{32}$') {
        throw 'Refusing cleanup outside the owned diagnostic test directory.'
    }
    Remove-Item -LiteralPath $resolvedFixture -Recurse -Force
}

Write-Host 'Inference diagnostics snapshot tests passed (selection, attribution fields, privacy, query failures, and mocked launcher capture wiring).'
