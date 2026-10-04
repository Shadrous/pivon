<#
.SYNOPSIS
    Start one user-requested diagnostic session and retain bounded native logs.
.DESCRIPTION
    This is an interactive opt-in launcher, not an automated inference test.
    It does not alter model settings or prevent a GPU/driver timeout. The app
    enables bounded content-free request/native diagnostics through a process
    environment variable. No conversation database or model is copied.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Executable
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'inference_diagnostics_snapshot.ps1')
$exePath = (Resolve-Path -LiteralPath $Executable).Path
if ([System.IO.Path]::GetFileName($exePath) -ine 'piertanova.exe') {
    throw 'Choose the diagnostic bundle piertanova.exe.'
}
if (Get-Process -Name piertanova,piertanova-daemon,llama-server -ErrorAction SilentlyContinue) {
    throw 'Close Piertanova and its inference server before starting a diagnostic session. No process was stopped.'
}
if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
    throw 'LOCALAPPDATA is unavailable; no application was started.'
}
$runId = (Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N')
$captureRoot = Join-Path $env:LOCALAPPDATA 'Piertanova\diagnostics'
$runDirectory = Join-Path $captureRoot $runId
New-Item -ItemType Directory -Path $runDirectory | Out-Null
$startTime = Get-Date
$previousDirectory = $env:PIERTANOVA_DIAGNOSTICS_DIR
$appProcess = $null
$exitCode = $null

try {
    $metadata = [ordered]@{
        started_utc = $startTime.ToUniversalTime().ToString('o')
        executable = $exePath
        executable_sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash
        api_sha256 = (Get-FileHash -LiteralPath (Join-Path (Split-Path $exePath) 'piertanova_api.dll') -Algorithm SHA256).Hash
        capture_directory = $runDirectory
        model_settings_changed = $false
    }
    $metadata | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $runDirectory 'session.json') -Encoding UTF8
    $env:PIERTANOVA_DIAGNOSTICS_DIR = $runDirectory
    try {
        Get-PiertanovaRuntimeSnapshot -Phase 'before-launch' |
            ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $runDirectory 'runtime-before-launch.json') -Encoding UTF8
    } catch {
        Write-Warning "Could not save before-launch runtime snapshot: $($_.Exception.Message)"
    }
    Write-Host "Diagnostics: $runDirectory"
    Write-Host 'This captures evidence; it does not fix or prevent the previous GPU reset.'
    Write-Host 'Send one Hello, then use tray Exit and wait for this launcher''s Saved diagnostic session message. Do not reboot or relaunch until the capture is reviewed.'
    Write-Host 'Do not repeatedly retry a failed request.'
    $appProcess = Start-Process -FilePath $exePath -WorkingDirectory (Split-Path $exePath) -PassThru
    $appProcess.WaitForExit()
    $exitCode = $appProcess.ExitCode
}
finally {
    $env:PIERTANOVA_DIAGNOSTICS_DIR = $previousDirectory
    $endTime = Get-Date
    if ($null -ne $appProcess) {
        try {
            Get-PiertanovaRuntimeSnapshot -Phase 'immediately-after-exit' |
                ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $runDirectory 'runtime-after-exit-immediate.json') -Encoding UTF8
        } catch {
            Write-Warning "Could not save immediate post-exit runtime snapshot: $($_.Exception.Message)"
        }
        $delayRemaining = $endTime.AddSeconds(2) - (Get-Date)
        if ($delayRemaining.TotalMilliseconds -gt 0) {
            Start-Sleep -Milliseconds ([int][Math]::Ceiling($delayRemaining.TotalMilliseconds))
        }
        try {
            Get-PiertanovaRuntimeSnapshot -Phase 'after-2-second-delay' |
                ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $runDirectory 'runtime-after-exit-2s.json') -Encoding UTF8
        } catch {
            Write-Warning "Could not save delayed post-exit runtime snapshot: $($_.Exception.Message)"
        }
    }
    [ordered]@{
        ended_utc = $endTime.ToUniversalTime().ToString('o')
        process_id = if ($null -ne $appProcess) { $appProcess.Id } else { $null }
        exit_code = $exitCode
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $runDirectory 'session-end.json') -Encoding UTF8

    # Keep only relevant driver/application events; never export full system logs.
    $eventRows = @()
    foreach ($channel in @('System', 'Application')) {
        try {
            $entries = @(Get-WinEvent -FilterHashtable @{
                LogName = $channel
                StartTime = $startTime.AddSeconds(-2)
                EndTime = $endTime.AddSeconds(1)
            } -ErrorAction SilentlyContinue | Where-Object {
                if ($channel -eq 'System') {
                    $_.ProviderName -in @('nvlddmkm', 'Display')
                } else {
                    $_.Id -in @(1000, 1001, 1002) -and
                    $_.Message -match 'piertanova|llama-server|LiveKernelEvent'
                }
            } | Select-Object -First 64)
            foreach ($entry in $entries) {
                $eventRows += [ordered]@{
                    channel = $channel
                    time_utc = $entry.TimeCreated.ToUniversalTime().ToString('o')
                    id = $entry.Id
                    provider = $entry.ProviderName
                    record_id = $entry.RecordId
                    xml = $entry.ToXml().Substring(0, [Math]::Min(16384, $entry.ToXml().Length))
                }
            }
        } catch {
            $eventRows += @{ channel = $channel; collection_failed = $true }
        }
    }
    ConvertTo-Json -InputObject @($eventRows) -Depth 5 |
        Set-Content -LiteralPath (Join-Path $runDirectory 'windows-events.json') -Encoding UTF8
    Write-Host "Saved diagnostic session: $runDirectory"
}
