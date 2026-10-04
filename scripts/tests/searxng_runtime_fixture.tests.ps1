[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$RuntimeRoot,
    [Parameter(Mandatory = $true)][string]$FixtureRoot,
    [switch]$HealthConfigOnly
)

$ErrorActionPreference = 'Stop'
$runtimePath = [IO.Path]::GetFullPath($RuntimeRoot)
$fixturePath = [IO.Path]::GetFullPath($FixtureRoot)
if (-not (Test-Path -LiteralPath $runtimePath -PathType Container)) { throw "Relocated SearXNG runtime is missing: $runtimePath" }
if (-not (Test-Path -LiteralPath $fixturePath -PathType Container)) { throw "Private fixture root is missing: $fixturePath" }
$ownerMarkerCandidates = @((Join-Path $fixturePath 'OWNER.txt'), (Join-Path $fixturePath 'P02_FIXTURE_OWNER.txt'))
$ownerMarker = $ownerMarkerCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (-not $ownerMarker) { throw "Refusing to use an unowned fixture root: $fixturePath" }

$pythonRoot = Join-Path $runtimePath 'python'
$appRoot = Join-Path $runtimePath 'app'
$pythonExe = Join-Path $pythonRoot 'python.exe'
$runner = Join-Path $appRoot 'run_server.py'
foreach ($required in @($pythonExe, $runner)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) { throw "Relocated SearXNG runtime is missing $required" }
}

$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$instanceName = 'Piertanova-' + [Guid]::NewGuid().ToString('N').Substring(0, 12)
$token = [Guid]::NewGuid().ToString('N')
$userData = Join-Path $fixturePath 'private-user-settings'
[void][IO.Directory]::CreateDirectory($userData)
$settingsPath = Join-Path $userData 'settings.yml'
$stdoutPath = Join-Path $fixturePath 'searxng.stdout.log'
$stderrPath = Join-Path $fixturePath 'searxng.stderr.log'
$savedEnvironment = @{}
foreach ($name in @('PATH', 'PYTHONHOME', 'PYTHONPATH', 'VIRTUAL_ENV', 'PYTHONDONTWRITEBYTECODE', 'SEARXNG_SETTINGS_PATH', 'SEARXNG_SECRET', 'PIERTANOVA_SEARXNG_READY_TOKEN', 'SEARXNG_DISABLE_ETC_SETTINGS', 'NO_PROXY', 'no_proxy', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'http_proxy', 'https_proxy', 'all_proxy')) {
    $savedEnvironment[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
$process = $null
$proxyProcess = $null
$httpClient = $null
try {
    $proxyScriptPath = Join-Path $fixturePath 'boot_network_proxy.py'
    $proxyLogPath = Join-Path $fixturePath 'boot_network_requests.log'
    $proxyPortPath = Join-Path $fixturePath 'boot_network_proxy.port'
    $proxyScript = @'
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import sys

request_log = Path(sys.argv[1])
ready_file = Path(sys.argv[2])

class BlockAndRecordProxy(BaseHTTPRequestHandler):
    def _block(self):
        with request_log.open("a", encoding="utf-8") as log:
            log.write(f"{self.command} {self.path}\n")
        self.send_response(502)
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True

    do_CONNECT = _block
    do_GET = _block
    do_HEAD = _block
    do_POST = _block
    do_PUT = _block
    do_DELETE = _block
    do_OPTIONS = _block
    do_PATCH = _block

    def log_message(self, _format, *_args):
        pass

server = ThreadingHTTPServer(("127.0.0.1", 0), BlockAndRecordProxy)
ready_file.write_text(str(server.server_port), encoding="ascii")
server.serve_forever()
'@
    [IO.File]::WriteAllText($proxyScriptPath, $proxyScript, [Text.UTF8Encoding]::new($false))
    $proxyStartInfo = [Diagnostics.ProcessStartInfo]::new()
    $proxyStartInfo.FileName = $pythonExe
    $proxyStartInfo.WorkingDirectory = $fixturePath
    $proxyStartInfo.UseShellExecute = $false
    $proxyStartInfo.CreateNoWindow = $true
    foreach ($argument in @($proxyScriptPath, $proxyLogPath, $proxyPortPath)) { [void]$proxyStartInfo.ArgumentList.Add($argument) }
    $proxyStartInfo.Environment['PYTHONHOME'] = $pythonRoot
    $proxyStartInfo.Environment['PYTHONPATH'] = ''
    $proxyStartInfo.Environment['VIRTUAL_ENV'] = ''
    $proxyStartInfo.Environment['PYTHONDONTWRITEBYTECODE'] = '1'
    $proxyProcess = [Diagnostics.Process]::new()
    $proxyProcess.StartInfo = $proxyStartInfo
    if (-not $proxyProcess.Start()) { throw 'Could not start the fixture-only outbound-request recorder.' }
    $proxyDeadline = [DateTime]::UtcNow.AddSeconds(5)
    while (-not (Test-Path -LiteralPath $proxyPortPath -PathType Leaf) -and -not $proxyProcess.HasExited -and [DateTime]::UtcNow -lt $proxyDeadline) {
        Start-Sleep -Milliseconds 25
    }
    if ($proxyProcess.HasExited -or -not (Test-Path -LiteralPath $proxyPortPath -PathType Leaf)) { throw 'Fixture-only outbound-request recorder failed to start.' }
    $proxyPort = [int]([IO.File]::ReadAllText($proxyPortPath).Trim())
    if ($proxyPort -lt 1 -or $proxyPort -gt 65535) { throw "Fixture proxy returned an invalid port: $proxyPort" }

    $settings = [IO.File]::ReadAllText((Join-Path $appRoot 'settings.yml'))
    if ($settings -notmatch '(?m)^\s+- wikidata\s*$' -or
        $settings -match '(?m)^\s*keep_only:\s*\[\s*\]\s*$' -or
        $settings -match '(?m)^\s+- (?:duckduckgo|wikipedia)\s*$') {
        throw 'Relocated startup fixture must use the shipped default-engine template with Wikidata removed.'
    }
    $settings = $settings.Replace('Piertanova-SearXNG', $instanceName)
    $settings = $settings.Replace('port: 8888', "port: $port")
    $settings = $settings.Replace('http://127.0.0.1:8888/', "http://127.0.0.1:$port/")
    $settings = $settings.TrimEnd("`r", "`n") + "`r`noutgoing:`r`n  proxies:`r`n    all://:`r`n      - http://127.0.0.1:$proxyPort`r`n"
    [IO.File]::WriteAllText($settingsPath, $settings, [Text.UTF8Encoding]::new($false))

    $env:PATH = "$pythonRoot;$env:SystemRoot\System32;$env:SystemRoot"
    if ($env:PATH.IndexOf('C:\Python314', [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw 'Relocated runtime PATH unexpectedly includes the build Python installation.' }
    $env:PYTHONHOME = $pythonRoot
    $env:PYTHONPATH = $null
    $env:VIRTUAL_ENV = $null
    $env:PYTHONDONTWRITEBYTECODE = '1'
    $env:SEARXNG_SETTINGS_PATH = $settingsPath
    $env:SEARXNG_SECRET = [Guid]::NewGuid().ToString('N')
    $env:PIERTANOVA_SEARXNG_READY_TOKEN = $token
    $env:SEARXNG_DISABLE_ETC_SETTINGS = '1'
    $env:NO_PROXY = '127.0.0.1,localhost'
    $env:no_proxy = $env:NO_PROXY
    $env:HTTP_PROXY = "http://127.0.0.1:$proxyPort"
    $env:HTTPS_PROXY = $env:HTTP_PROXY
    $env:ALL_PROXY = $env:HTTP_PROXY
    $env:http_proxy = $env:HTTP_PROXY
    $env:https_proxy = $env:HTTPS_PROXY
    $env:all_proxy = $env:ALL_PROXY
    [IO.File]::WriteAllText($stdoutPath, '', [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText($stderrPath, '', [Text.UTF8Encoding]::new($false))
    $startInfo = [Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $pythonExe
    $startInfo.WorkingDirectory = $appRoot
    $startInfo.UseShellExecute = $false
    $startInfo.RedirectStandardOutput = $true
    $startInfo.RedirectStandardError = $true
    foreach ($argument in @($runner, '--host', '127.0.0.1', '--port', [string]$port, '--threads', '2')) { [void]$startInfo.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::new()
    $process.StartInfo = $startInfo
    if (-not $process.Start()) { throw 'Could not start relocated SearXNG.' }
    $stdoutTask = $process.StandardOutput.ReadLineAsync()
    $stderrTask = $process.StandardError.ReadLineAsync()
    $expectedMarker = "PIERTANOVA_SEARXNG_READY:$token"
    $deadline = [DateTime]::UtcNow.AddSeconds(18)
    $sawMarker = $false
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($process.HasExited) {
            throw "Relocated SearXNG exited with code $($process.ExitCode): $([IO.File]::ReadAllText($stderrPath))"
        }
        if ($stdoutTask.IsCompleted) {
            $line = $stdoutTask.GetAwaiter().GetResult()
            if ($null -ne $line) {
                [IO.File]::AppendAllText($stdoutPath, $line + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
                if ($line -ceq $expectedMarker) { $sawMarker = $true; break }
                $stdoutTask = $process.StandardOutput.ReadLineAsync()
            }
        }
        if ($stderrTask.IsCompleted) {
            $line = $stderrTask.GetAwaiter().GetResult()
            if ($null -ne $line) {
                [IO.File]::AppendAllText($stderrPath, $line + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
                $stderrTask = $process.StandardError.ReadLineAsync()
            }
        }
        Start-Sleep -Milliseconds 25
    }
    if (-not $sawMarker) { throw "Relocated SearXNG did not emit its readiness marker within 18 seconds: $([IO.File]::ReadAllText($stderrPath))" }
    [IO.File]::WriteAllText((Join-Path $fixturePath 'ready.result'), [DateTime]::UtcNow.ToString('O'), [Text.UTF8Encoding]::new($false))
    Start-Sleep -Milliseconds 1500
    $startupNetworkRequests = if (Test-Path -LiteralPath $proxyLogPath -PathType Leaf) { [IO.File]::ReadAllText($proxyLogPath) } else { '' }
    if (-not [string]::IsNullOrWhiteSpace($startupNetworkRequests)) {
        [IO.File]::WriteAllText((Join-Path $fixturePath 'startup-network.result'), $startupNetworkRequests, [Text.UTF8Encoding]::new($false))
        throw "Relocated SearXNG attempted an outbound boot request through the fixture proxy: $($startupNetworkRequests.Trim())"
    }
    [IO.File]::WriteAllText((Join-Path $fixturePath 'startup-network.result'), '0 outbound startup requests', [Text.UTF8Encoding]::new($false))

    $listenerPid = @(Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue | Select-Object -ExpandProperty OwningProcess -Unique)
    if ($listenerPid.Count -ne 1 -or [int]$listenerPid[0] -ne $process.Id) { throw "Expected listener PID $($process.Id) on port $port, got '$($listenerPid -join ',')'." }
    $handler = [Net.Http.HttpClientHandler]::new()
    $handler.UseProxy = $false
    $httpClient = [Net.Http.HttpClient]::new($handler)
    $httpClient.Timeout = [TimeSpan]::FromSeconds(5)
    $healthResponse = $httpClient.GetAsync("http://127.0.0.1:$port/healthz").GetAwaiter().GetResult()
    $healthBody = $healthResponse.Content.ReadAsStringAsync().GetAwaiter().GetResult()
    if (-not $healthResponse.IsSuccessStatusCode) { throw "SearXNG /healthz returned HTTP $([int]$healthResponse.StatusCode): $healthBody" }
    $configurationResponse = $httpClient.GetAsync("http://127.0.0.1:$port/config").GetAwaiter().GetResult()
    $configurationBody = $configurationResponse.Content.ReadAsStringAsync().GetAwaiter().GetResult()
    if (-not $configurationResponse.IsSuccessStatusCode) { throw "SearXNG /config returned HTTP $([int]$configurationResponse.StatusCode): $configurationBody" }
    $configuration = $configurationBody | ConvertFrom-Json
    if ($configuration.instance_name -cne $instanceName) { throw "SearXNG /config returned an unexpected instance identity: '$($configuration.instance_name)'." }
    [IO.File]::WriteAllText((Join-Path $fixturePath 'health-config.result'), "port=$port; listener_pid=$($listenerPid[0]); child_pid=$($process.Id); health=$([int]$healthResponse.StatusCode); health_body_length=$($healthBody.Length); config=$([int]$configurationResponse.StatusCode); config_body_length=$($configurationBody.Length); instance=$($configuration.instance_name)", [Text.UTF8Encoding]::new($false))
    Write-Output "Relocated SearXNG passed /healthz (HTTP $([int]$healthResponse.StatusCode)) and /config (HTTP $([int]$configurationResponse.StatusCode)) with 0 outbound startup requests; listener PID $($listenerPid[0]) matches child PID $($process.Id)."
    if ($HealthConfigOnly) { return }
    $searchResponse = $httpClient.GetAsync("http://127.0.0.1:$port/search?q=portable-runtime&format=json&engines=piertanova_fixture_no_remote_engine").GetAwaiter().GetResult()
    $searchBody = $searchResponse.Content.ReadAsStringAsync().GetAwaiter().GetResult()
    $searchJson = $searchBody | ConvertFrom-Json
    if (-not $searchResponse.IsSuccessStatusCode -or
        $searchResponse.Content.Headers.ContentType.MediaType -cne 'application/json' -or
        $searchJson.query -cne 'portable-runtime' -or $null -eq $searchJson.results) {
        throw 'SearXNG /search did not return the expected JSON response schema.'
    }
    [IO.File]::WriteAllText((Join-Path $fixturePath 'search.result'), "status=$([int]$searchResponse.StatusCode); content_length=$($searchBody.Length); results=$($searchJson.results.Count)", [Text.UTF8Encoding]::new($false))
    Write-Output "Relocated SearXNG passed /healthz, /config identity '$instanceName', and JSON /search using bundled CPython with system Python absent from PATH."
} catch {
    [IO.File]::WriteAllText((Join-Path $fixturePath 'probe-error.txt'), $_.ToString(), [Text.UTF8Encoding]::new($false))
    throw
} finally {
    if ($null -ne $httpClient) { $httpClient.Dispose() }
    if ($null -ne $process) {
        if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
        $process.Dispose()
    }
    if ($null -ne $proxyProcess) {
        if (-not $proxyProcess.HasExited) { Stop-Process -Id $proxyProcess.Id -Force -ErrorAction SilentlyContinue }
        $proxyProcess.Dispose()
    }
    foreach ($name in $savedEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $savedEnvironment[$name], 'Process')
    }
}
