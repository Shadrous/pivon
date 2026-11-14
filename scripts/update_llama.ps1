# Replace bin\llama with the pinned llama.cpp Windows CUDA build.
#
# Downloads the two release archives, refuses them unless their SHA-256
# digests match the pins below, checks the extracted build number, and swaps
# the folder in place. The previous build is kept as bin\llama.previous for
# rollback. To move to a newer build, update $Tag and the two digests from
# the GitHub release page (or `gh release view <tag> -R ggml-org/llama.cpp
# --json assets`), run this script, then run the app and the engine benchmark.
param(
    [string]$ProjectRoot = (Split-Path -Parent $PSScriptRoot)
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$Tag = 'b12387'
$Build = '12387'
$Assets = @(
    @{ Name = 'llama-b12387-bin-win-cuda-13.5-x64.zip'; Sha256 = '451b353723c8ef9788ed0b6757010500f01d89ffac6f9d7dc910997847f0361d' },
    @{ Name = 'cudart-llama-bin-win-cuda-13.5-x64.zip'; Sha256 = 'c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba' }
)
$RequiredFiles = @(
    'llama-server.exe', 'llama-server-impl.dll', 'llama.dll', 'llama-common.dll', 'mtmd.dll',
    'ggml.dll', 'ggml-base.dll', 'ggml-cuda.dll', 'ggml-rpc.dll', 'ggml-cpu-x64.dll',
    'cudart64_13.dll', 'cublas64_13.dll', 'cublasLt64_13.dll', 'libomp.dll', 'LICENSE-LLVM-OpenMP'
)

$binDirectory = Join-Path $ProjectRoot 'bin'
$target = Join-Path $binDirectory 'llama'
$staging = Join-Path $binDirectory 'llama.new'
$previous = Join-Path $binDirectory 'llama.previous'
$downloads = Join-Path ([System.IO.Path]::GetTempPath()) "piertanova-llama-$Tag"

$running = Get-Process -Name 'llama-server' -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith($target, [System.StringComparison]::OrdinalIgnoreCase) }
if ($running) {
    throw "llama-server is running from $target. Quit Piertanova (tray > Quit) and run this again."
}

New-Item -ItemType Directory -Force -Path $downloads | Out-Null
if (Test-Path $staging) { Remove-Item -Recurse -Force $staging }
New-Item -ItemType Directory -Path $staging | Out-Null

foreach ($asset in $Assets) {
    $file = Join-Path $downloads $asset.Name
    $valid = (Test-Path $file) -and ((Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant() -eq $asset.Sha256)
    if (-not $valid) {
        $url = "https://github.com/ggml-org/llama.cpp/releases/download/$Tag/$($asset.Name)"
        Write-Host "Downloading $url"
        Invoke-WebRequest -Uri $url -OutFile $file -UseBasicParsing
        $hash = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant()
        if ($hash -ne $asset.Sha256) {
            Remove-Item -Force $file
            throw "SHA-256 mismatch for $($asset.Name): expected $($asset.Sha256), got $hash"
        }
    }
    Expand-Archive -Path $file -DestinationPath $staging -Force
}

foreach ($name in $RequiredFiles) {
    if (-not (Test-Path (Join-Path $staging $name) -PathType Leaf)) {
        throw "The $Tag archives did not contain $name; the release layout changed. Nothing was replaced."
    }
}
$version = & (Join-Path $staging 'llama-server.exe') --version 2>&1 | Out-String
if ($version -notmatch "build $Build") {
    throw "Extracted llama-server reports '$($version.Trim())', expected build $Build. Nothing was replaced."
}

if (Test-Path $previous) { Remove-Item -Recurse -Force $previous }
if (Test-Path $target) { Rename-Item -Path $target -NewName 'llama.previous' }
Rename-Item -Path $staging -NewName 'llama'

Write-Host "bin\llama is now llama.cpp $Tag." -ForegroundColor Green
Write-Host "Rollback: delete bin\llama and rename bin\llama.previous to bin\llama."
