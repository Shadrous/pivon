function Get-PiertanovaRuntimeSnapshot {
    [CmdletBinding()]
    param([Parameter(Mandatory = $true)][string]$Phase)

    $snapshot = [ordered]@{
        phase = $Phase
        captured_utc = [DateTime]::UtcNow.ToString('o')
        processes_available = $false
        processes_error = $null
        processes_truncated = $false
        processes = @()
        services_available = $false
        services_error = $null
        services_truncated = $false
        services = @()
        listeners_available = $false
        listeners_error = $null
        listeners_truncated = $false
        listeners = @()
    }

    $processRows = @()
    try {
        $allProcesses = @(Get-CimInstance -ClassName Win32_Process -ErrorAction Stop)
        $selectedProcesses = @($allProcesses | Where-Object {
            $_.Name -match '^(?i:piertanova(?:-daemon)?|llama-server)(\.exe)?$' -or
            $_.ExecutablePath -match '(?i)searxng'
        })
        $snapshot.processes_truncated = $selectedProcesses.Count -gt 128
        $processRows = @($selectedProcesses | Select-Object -First 128 | ForEach-Object {
            [ordered]@{
                pid = [int]$_.ProcessId
                parent_pid = [int]$_.ParentProcessId
                creation_time = if ($_.CreationDate) { ([DateTime]$_.CreationDate).ToUniversalTime().ToString('o') } else { $null }
                executable_path = $_.ExecutablePath
            }
        })
        $snapshot.processes_available = $true
        $snapshot.processes = @($processRows)
    } catch {
        $snapshot.processes_error = $_.Exception.Message
    }

    $pids = @($processRows | ForEach-Object { $_.pid })
    try {
        $selectedServices = @(Get-CimInstance -ClassName Win32_Service -ErrorAction Stop | Where-Object {
            $_.Name -match '(?i)piertanova' -or $_.DisplayName -match '(?i)piertanova' -or
            ($_.ProcessId -gt 0 -and $pids -contains [int]$_.ProcessId)
        })
        $snapshot.services_truncated = $selectedServices.Count -gt 128
        $serviceRows = @($selectedServices | Select-Object -First 128 | ForEach-Object {
            [ordered]@{
                name = $_.Name
                display_name = $_.DisplayName
                state = $_.State
                process_id = [int]$_.ProcessId
                start_mode = $_.StartMode
            }
        })
        $snapshot.services_available = $true
        $snapshot.services = @($serviceRows)
    } catch {
        $snapshot.services_error = $_.Exception.Message
    }

    try {
        $selectedConnections = @(Get-NetTCPConnection -ErrorAction Stop | Where-Object {
            $_.State -eq 'Listen' -and ($_.LocalPort -in @(8080, 8888) -or $pids -contains [int]$_.OwningProcess)
        })
        $snapshot.listeners_truncated = $selectedConnections.Count -gt 128
        $connections = @($selectedConnections | Select-Object -First 128 | ForEach-Object {
            [ordered]@{
                local_address = $_.LocalAddress
                local_port = [int]$_.LocalPort
                remote_address = $_.RemoteAddress
                remote_port = [int]$_.RemotePort
                state = [string]$_.State
                owning_pid = [int]$_.OwningProcess
            }
        })
        $snapshot.listeners_available = $true
        $snapshot.listeners = @($connections)
    } catch {
        $snapshot.listeners_error = $_.Exception.Message
    }

    return $snapshot
}
