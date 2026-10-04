$ErrorActionPreference = 'Stop'

function Assert-True {
    param([bool]$Value, [string]$Message)
    if (-not $Value) { throw $Message }
}

function Assert-Equal {
    param([string]$Expected, [string]$Actual, [string]$Message)
    if ($Expected -cne $Actual) { throw "$Message (expected '$Expected', got '$Actual')" }
}

function Invoke-ExpectFailure {
    param([scriptblock]$Action, [string]$ExpectedText)
    try {
        & $Action 2>&1 | Out-Null
    } catch {
        $message = $_.Exception.Message
        if (-not [string]::IsNullOrWhiteSpace($ExpectedText) -and $message -notlike "*$ExpectedText*") {
            throw "Expected failure containing '$ExpectedText', got: $message"
        }
        return $message
    }
    throw "Expected an error containing '$ExpectedText', but the command succeeded."
}

function Assert-BundleHashManifest {
    param([string]$DirectoryPath)
    $manifestPath = Join-Path $DirectoryPath 'SHA256SUMS.txt'
    $entries = @{}
    foreach ($line in Get-Content -LiteralPath $manifestPath) {
        if ($line -notmatch '\A([0-9a-f]{64})  (.+)\z') { throw "Malformed release checksum: $line" }
        $entries[$Matches[2].Replace('/', '\')] = $Matches[1]
    }
    $actualFiles = @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -File | Where-Object { $_.FullName -cne $manifestPath })
    Assert-Equal "$($actualFiles.Count)" "$($entries.Count)" 'Every actual bundle file must appear in the checksum manifest'
    foreach ($file in $actualFiles) {
        $relative = $file.FullName.Substring($DirectoryPath.Length + 1).Replace('/', '\')
        if (-not $entries.ContainsKey($relative)) { throw "Checksum manifest omits $relative" }
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        Assert-Equal $entries[$relative] $hash "Checksum mismatch for $relative"
    }
}

function Write-FixtureChecksumManifest {
    param([string]$DirectoryPath)
    $manifestPath = Join-Path $DirectoryPath 'SHA256SUMS.txt'
    $files = @(Get-ChildItem -LiteralPath $DirectoryPath -Recurse -File | Where-Object { $_.FullName -cne $manifestPath } | Sort-Object FullName)
    $lines = foreach ($file in $files) {
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        $relative = $file.FullName.Substring($DirectoryPath.Length + 1).Replace('\', '/')
        "$hash  $relative"
    }
    Set-Content -LiteralPath $manifestPath -Value $lines -Encoding UTF8
}

function Get-FixtureRuntimeInventorySha256 {
    param([object[]]$Files)
    $canonicalLines = [System.Collections.Generic.List[string]]::new()
    foreach ($record in $Files) {
        $path = [string]$record.path
        $hash = ([string]$record.sha256).ToLowerInvariant()
        $canonicalLines.Add("$path`t$hash`n")
    }
    $canonicalLines.Sort([StringComparer]::Ordinal)
    $canonicalContent = [string]::Concat($canonicalLines.ToArray())
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([Text.UTF8Encoding]::new($false).GetBytes($canonicalContent))
        return [BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Write-FixtureFile {
    param([string]$Path, [string]$Contents = 'fixture binary')
    $parent = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $parent -PathType Container)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
    [System.IO.File]::WriteAllText($Path, $Contents)
}

$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).ProviderPath
$ownerRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("Piertanova-release-fixtures-{0}" -f [Guid]::NewGuid().ToString('N'))
$projectRoot = Join-Path $ownerRoot 'project'
$outsideRoot = Join-Path $ownerRoot 'outside-project'
$junctionPath = Join-Path $projectRoot 'linked-output'
$ownerMarker = Join-Path $ownerRoot 'P02_FIXTURE_OWNER.txt'
$junctionCreated = $false

try {
    New-Item -ItemType Directory -Path $ownerRoot,$projectRoot,$outsideRoot | Out-Null
    Set-Content -LiteralPath $ownerMarker -Value 'Private P02 release fixture root' -Encoding UTF8

    $scriptsDirectory = Join-Path $projectRoot 'scripts'
    $windowsPackagingDirectory = Join-Path $projectRoot 'windows\packaging'
    New-Item -ItemType Directory -Path $scriptsDirectory,$windowsPackagingDirectory | Out-Null
    Copy-Item -LiteralPath (Join-Path $repoRoot 'scripts\build_release.ps1') -Destination $scriptsDirectory
    Copy-Item -LiteralPath (Join-Path $repoRoot 'scripts\package_msix.ps1') -Destination $scriptsDirectory
    foreach ($name in @('prepare_searxng_runtime.ps1', 'searxng_runtime.lock.json', 'searxng_runtime_requirements.txt', 'searxng_run_server.py', 'searxng_settings_template.yml', 'tests\searxng_runtime_fixture.tests.ps1')) {
        $destination = Join-Path $scriptsDirectory $name
        $destinationParent = Split-Path -Parent $destination
        if (-not (Test-Path -LiteralPath $destinationParent -PathType Container)) { New-Item -ItemType Directory -Path $destinationParent -Force | Out-Null }
        Copy-Item -LiteralPath (Join-Path $repoRoot "scripts\$name") -Destination $destination
    }
    foreach ($name in @('install_service.ps1', 'uninstall_service.ps1', 'startup_contract.ps1')) {
        Copy-Item -LiteralPath (Join-Path $repoRoot "scripts\$name") -Destination $scriptsDirectory
    }
    Copy-Item -LiteralPath (Join-Path $repoRoot 'windows\packaging\AppxManifest.xml') -Destination $windowsPackagingDirectory
    Copy-Item -LiteralPath (Join-Path $repoRoot 'windows\packaging\default.toml') -Destination $windowsPackagingDirectory

    $fixtureTemplate = Join-Path $windowsPackagingDirectory 'default.toml'
    $releaseDirectory = Join-Path $projectRoot 'flutter\build\windows\x64\runner\Release'
    $flutterAssets = Join-Path $releaseDirectory 'data\flutter_assets'
    $llamaDirectory = Join-Path $projectRoot 'bin\llama'
    $rustRelease = Join-Path $projectRoot 'rust\target\release'
    $appIcon = Join-Path $projectRoot 'flutter\assets\icon\app_icon.png'
    Write-FixtureFile -Path (Join-Path $projectRoot 'LICENSE-APACHE') -Contents 'fixture application license text'
    Write-FixtureFile -Path (Join-Path $llamaDirectory 'LICENSE-LLVM-OpenMP') -Contents 'fixture OpenMP license text'

    foreach ($name in @('piertanova.exe', 'flutter_windows.dll', 'file_selector_windows_plugin.dll', 'native_assets.json')) {
        Write-FixtureFile -Path (Join-Path $releaseDirectory $name) -Contents "fixture-$name"
    }
    Write-FixtureFile -Path (Join-Path $releaseDirectory 'piertanova_api.dll') -Contents 'identical fixture api dll'
    Write-FixtureFile -Path (Join-Path $rustRelease 'piertanova_api.dll') -Contents 'identical fixture api dll'
    Write-FixtureFile -Path (Join-Path $rustRelease 'piertanova-cli.exe') -Contents 'fixture CLI'
    Write-FixtureFile -Path (Join-Path $releaseDirectory 'data\app.so') -Contents 'fixture Flutter AOT library'
    Write-FixtureFile -Path (Join-Path $releaseDirectory 'data\icudtl.dat') -Contents 'fixture ICU data'
    foreach ($relative in @(
        'AssetManifest.bin', 'FontManifest.json', 'NativeAssetsManifest.json', 'NOTICES.Z',
        'fonts\MaterialIcons-Regular.otf', 'shaders\ink_sparkle.frag', 'shaders\stretch_effect.frag'
    )) {
        $contents = if ($relative -eq 'NativeAssetsManifest.json') { '{"format-version":[1,0,0],"native-assets":{}}' } else { "fixture asset $relative" }
        Write-FixtureFile -Path (Join-Path $flutterAssets $relative) -Contents $contents
    }
    Write-FixtureFile -Path (Join-Path $releaseDirectory 'config\default.toml') -Contents "system_prompt = 'LOCAL DEVELOPER PROMPT'; data_dir = 'C:\Users\secret\runtime'"
    Write-FixtureFile -Path (Join-Path $releaseDirectory 'developer.pdb') -Contents 'developer debug symbols'
    Write-FixtureFile -Path (Join-Path $releaseDirectory 'data\logs\protected-runtime.log') -Contents 'captured private log'
    Write-FixtureFile -Path (Join-Path $projectRoot 'rust\config\mcp_servers.json') -Contents '{"mcpServers":{"local":{"command":"private-program"}}}'
    Write-FixtureFile -Path (Join-Path $projectRoot 'data\models\private-user-model.gguf') -Contents 'private model fixture'
    Write-FixtureFile -Path (Join-Path $projectRoot 'data\logs\protected-user-log.txt') -Contents 'protected user data'
    Write-FixtureFile -Path $appIcon -Contents 'fixture PNG bytes'

    $llamaRequired = @(
        'llama-server.exe', 'llama-server-impl.dll', 'llama.dll', 'llama-common.dll', 'mtmd.dll',
        'ggml.dll', 'ggml-base.dll', 'ggml-cuda.dll', 'ggml-rpc.dll',
        'cudart64_13.dll', 'cublas64_13.dll', 'cublasLt64_13.dll', 'libomp.dll'
    )
    foreach ($name in $llamaRequired) { Write-FixtureFile -Path (Join-Path $llamaDirectory $name) -Contents "fixture-$name" }
    $cpuBackendDllNames = @(
        'ggml-cpu-alderlake.dll', 'ggml-cpu-cannonlake.dll', 'ggml-cpu-cascadelake.dll',
        'ggml-cpu-cooperlake.dll', 'ggml-cpu-haswell.dll', 'ggml-cpu-icelake.dll',
        'ggml-cpu-ivybridge.dll', 'ggml-cpu-piledriver.dll', 'ggml-cpu-sandybridge.dll',
        'ggml-cpu-sapphirerapids.dll', 'ggml-cpu-skylakex.dll', 'ggml-cpu-sse42.dll',
        'ggml-cpu-x64.dll', 'ggml-cpu-zen4.dll'
    )
    foreach ($name in $cpuBackendDllNames) { Write-FixtureFile -Path (Join-Path $llamaDirectory $name) -Contents "fixture-$name" }
    Write-FixtureFile -Path (Join-Path $llamaDirectory 'llama-bench.exe') -Contents 'unrelated benchmark executable'
    Write-FixtureFile -Path (Join-Path $llamaDirectory 'private-local-runtime.txt') -Contents 'must not be copied'

    $builder = Join-Path $scriptsDirectory 'build_release.ps1'
    $packager = Join-Path $scriptsDirectory 'package_msix.ps1'
    $missingCases = @(
        @{ RelativePath = 'flutter\build\windows\x64\runner\Release\file_selector_windows_plugin.dll'; Output = 'missing-plugin'; Expected = 'file_selector_windows_plugin.dll' },
        @{ RelativePath = 'rust\target\release\piertanova-cli.exe'; Output = 'missing-cli'; Expected = 'piertanova-cli.exe' },
        @{ RelativePath = 'flutter\build\windows\x64\runner\Release\piertanova_api.dll'; Output = 'missing-api'; Expected = 'piertanova_api.dll' },
        @{ RelativePath = 'flutter\build\windows\x64\runner\Release\data\app.so'; Output = 'missing-flutter-aot'; Expected = 'data\app.so' },
        @{ RelativePath = 'bin\llama\llama-server-impl.dll'; Output = 'missing-server-runtime'; Expected = 'llama-server-impl.dll' },
        @{ RelativePath = 'flutter\build\windows\x64\runner\Release\data\flutter_assets\shaders\stretch_effect.frag'; Output = 'missing-flutter-asset'; Expected = 'stretch_effect.frag' },
        @{ RelativePath = 'bin\llama\ggml-cpu-zen4.dll'; Output = 'missing-cpu-backend'; Expected = 'ggml-cpu-zen4.dll' },
        @{ RelativePath = 'windows\packaging\default.toml'; Output = 'missing-config'; Expected = 'sanitized default configuration template' }
    )
    foreach ($case in $missingCases) {
        $source = Join-Path $projectRoot $case.RelativePath
        $saved = [System.IO.File]::ReadAllBytes($source)
        Remove-Item -LiteralPath $source -Force
        try {
            [void](Invoke-ExpectFailure -ExpectedText $case.Expected -Action {
                & $builder -SkipRust -SkipFlutter -OutputDir $case.Output
            })
            Assert-True (-not (Test-Path -LiteralPath (Join-Path $projectRoot $case.Output))) "Missing $($case.Expected) must fail before output or ZIP creation."
        } finally {
            [System.IO.File]::WriteAllBytes($source, $saved)
        }
    }

    [void](Invoke-ExpectFailure -ExpectedText 'Version must contain' -Action {
        & $builder -SkipRust -SkipFlutter -Version '..\escape'
    })
    [void](Invoke-ExpectFailure -ExpectedText 'OutputDir' -Action {
        & $builder -SkipRust -SkipFlutter -OutputDir ([System.IO.Path]::GetFullPath((Join-Path $outsideRoot 'absolute-output')))
    })
    [void](Invoke-ExpectFailure -ExpectedText 'traversal' -Action {
        & $builder -SkipRust -SkipFlutter -OutputDir '..\escaped-output'
    })

    $escapedOutput = Join-Path $outsideRoot 'release-output'
    Write-FixtureFile -Path (Join-Path $outsideRoot 'guard.txt') -Contents 'outside target must stay intact'
    New-Item -ItemType Junction -Path $junctionPath -Target $outsideRoot | Out-Null
    $junctionCreated = $true
    [void](Invoke-ExpectFailure -ExpectedText 'reparse point' -Action {
        & $builder -SkipRust -SkipFlutter -OutputDir 'linked-output'
    })
    Assert-True (-not (Test-Path -LiteralPath $escapedOutput)) 'Junction output attack must not create a bundle outside the fixture project.'
    Assert-Equal 'outside target must stay intact' (Get-Content -LiteralPath (Join-Path $outsideRoot 'guard.txt') -Raw).Trim() 'Junction target contents must remain untouched'
    $linkItem = Get-Item -LiteralPath $junctionPath -Force
    Assert-True (($linkItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) 'Expected the fixture junction before removing it.'
    [System.IO.Directory]::Delete($junctionPath)
    $junctionCreated = $false

    [void](Invoke-ExpectFailure -ExpectedText 'Version must contain' -Action {
        & $packager -Version '..\escape' -Publisher 'CN=Fixture' -MakeAppxPath $PSHOME
    })
    [void](Invoke-ExpectFailure -ExpectedText 'OutputDir' -Action {
        & $packager -Publisher 'CN=Fixture' -ExpectedBundleManifestHash ('0' * 64) `
            -OutputDir ([System.IO.Path]::GetFullPath((Join-Path $outsideRoot 'absolute-output')))
    })

    & $builder -SkipRust -SkipFlutter -Version '0.5.0' -OutputDir 'package-out' `
        -SearxngSourcePath (Join-Path $repoRoot 'bin\searxng') `
        -SearxngVenvPath (Join-Path $repoRoot 'bin\searxng\.venv')
    $bundle = Join-Path $projectRoot 'package-out\Piertanova-v0.5.0-win-x64'
    $fixtureManifestHash = (Get-FileHash -LiteralPath (Join-Path $bundle 'SHA256SUMS.txt') -Algorithm SHA256).Hash.ToLowerInvariant()
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'Piertanova.exe')) 'GUI executable must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'piertanova-cli.exe')) 'CLI executable must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'piertanova_api.dll')) 'API DLL must be packaged next to the GUI.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'data\app.so')) 'Flutter release AOT library must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\llama\llama-server-impl.dll')) 'The llama launcher implementation DLL must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\llama\cublasLt64_13.dll')) 'The selected CUDA runtime libraries must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'Assets\Piertanova.png')) 'The MSIX logo source must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'LICENSE-APACHE')) 'Application license text must be packaged.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\llama\LICENSE-LLVM-OpenMP')) 'Vendored OpenMP license text must stay beside its runtime library.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\searxng\python\python.exe')) 'Portable CPython must ship under the app-managed SearXNG runtime.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\searxng\app\run_server.py')) 'The managed SearXNG launcher must ship under the app runtime.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\searxng\app\settings.yml')) 'A secret-free SearXNG per-user config template must ship under the app runtime.'
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'bin\searxng\app\LICENSE-SEARXNG')) 'SearXNG license text must be included.'
    $searxngManifest = Get-Content -LiteralPath (Join-Path $bundle 'bin\searxng\RUNTIME_MANIFEST.json') -Raw | ConvertFrom-Json
    $searxngLock = Get-Content -LiteralPath (Join-Path $scriptsDirectory 'searxng_runtime.lock.json') -Raw | ConvertFrom-Json
    Assert-Equal '2664e5018252a114cb6f0717e974b57ec1f9408d' $searxngManifest.source.commit 'Packaged SearXNG source must match the pinned commit'
    Assert-Equal '3.14.4' $searxngManifest.pythonVersion 'Packaged Python runtime must match the pinned portable version'
    Assert-Equal $searxngLock.runtimeInventorySha256 $searxngManifest.runtimeInventorySha256 'Packaged SearXNG file-list/content digest must match the pinned lock'
    Assert-True ((Get-Content -LiteralPath (Join-Path $bundle 'bin\searxng\app\settings.yml') -Raw) -match '(?m)^\s*secret_key:\s*""\s*$') 'Bundled SearXNG template must never contain a shared usable secret.'
    Assert-True (@(Get-ChildItem -LiteralPath (Join-Path $bundle 'bin\searxng') -Recurse -Force | Where-Object { $_.Name -in @('.git', '.venv', '__pycache__') }).Count -eq 0) 'The portable runtime must exclude repository, virtualenv, and cache directories.'
    Assert-True (@(Get-ChildItem -LiteralPath (Join-Path $bundle 'bin\searxng') -Recurse -File | Where-Object { $_.Extension -in @('.pyc', '.pyo') }).Count -eq 0) 'The portable runtime must exclude Python bytecode.'
    & (Join-Path $scriptsDirectory 'tests\searxng_runtime_fixture.tests.ps1') `
        -RuntimeRoot (Join-Path $bundle 'bin\searxng') -FixtureRoot $ownerRoot
    Assert-True (Test-Path -LiteralPath (Join-Path $bundle 'FIRST_RUN.txt')) 'The first-run model prerequisites must be explicit.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $bundle 'llama-bench.exe'))) 'Unrelated llama executables must not be packaged.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $bundle 'developer.pdb'))) 'Developer build artifacts must not be packaged.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $bundle 'data\logs\protected-runtime.log'))) 'Runtime log files must not be packaged.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $bundle 'rust\config\mcp_servers.json'))) 'Local MCP commands must not be packaged.'
    Assert-True (@(Get-ChildItem -LiteralPath $bundle -Recurse -File -Filter '*.gguf').Count -eq 0) 'Model weights must not be copied into the release.'
    Assert-Equal (Get-FileHash -LiteralPath $fixtureTemplate -Algorithm SHA256).Hash (Get-FileHash -LiteralPath (Join-Path $bundle 'config\default.toml') -Algorithm SHA256).Hash 'Packaged config must match the sanitized allowlist template'
    Assert-True ((Get-Content -LiteralPath (Join-Path $bundle 'FIRST_RUN.txt') -Raw).Contains('%LOCALAPPDATA%\Piertanova\data\models')) 'First-run instructions must name the P03 writable model location.'
    Assert-BundleHashManifest -DirectoryPath $bundle
    Assert-True (Test-Path -LiteralPath (Join-Path $projectRoot 'data\logs\protected-user-log.txt')) 'Protected source runtime data must remain untouched.'
    Assert-True (Test-Path -LiteralPath (Join-Path $projectRoot 'data\models\private-user-model.gguf')) 'Protected source models must remain untouched.'

    $fakeMakeAppx = Join-Path $ownerRoot 'fake-MakeAppx.ps1'
    $fakeSignTool = Join-Path $ownerRoot 'fake-SignTool.ps1'
    $packEvidence = Join-Path $ownerRoot 'msix-pack-evidence.txt'
    $signEvidence = Join-Path $ownerRoot 'sign-tool-invoked.txt'
    $fakeMakeAppxSource = @'
$arguments = @($args)
$sourceDirectory = $null
$packagePath = $null
for ($index = 0; $index -lt $arguments.Count; $index++) {
    if ($arguments[$index] -eq '/d') { $sourceDirectory = $arguments[$index + 1] }
    if ($arguments[$index] -eq '/p') { $packagePath = $arguments[$index + 1] }
}
if (-not $sourceDirectory -or -not $packagePath) { throw 'Fixture MakeAppx received incomplete arguments.' }
$manifest = [System.Xml.XmlDocument]::new()
$manifest.Load((Join-Path $sourceDirectory 'AppxManifest.xml'))
$namespaces = [System.Xml.XmlNamespaceManager]::new($manifest.NameTable)
$namespaces.AddNamespace('appx', 'http://schemas.microsoft.com/appx/manifest/foundation/windows10')
$identity = $manifest.SelectSingleNode('/appx:Package/appx:Identity', $namespaces)
$checksumManifest = @(Get-Content -LiteralPath (Join-Path $sourceDirectory 'SHA256SUMS.txt'))
$appxHash = (Get-FileHash -LiteralPath (Join-Path $sourceDirectory 'AppxManifest.xml') -Algorithm SHA256).Hash.ToLowerInvariant()
$hasManifestHash = @($checksumManifest | Where-Object { $_ -eq "$appxHash  AppxManifest.xml" }).Count -eq 1
$evidence = @("publisher=$($identity.Publisher)", "version=$($identity.Version)", "manifestHash=$hasManifestHash")
Set-Content -LiteralPath $env:PIERTANOVA_P02_PACK_EVIDENCE -Value $evidence -Encoding UTF8
[System.IO.File]::WriteAllText($packagePath, 'fixture msix container')
$global:LASTEXITCODE = 0
'@
    Set-Content -LiteralPath $fakeMakeAppx -Value $fakeMakeAppxSource -Encoding UTF8
    $fakeSignToolSource = @'
Set-Content -LiteralPath $env:PIERTANOVA_P02_SIGN_EVIDENCE -Value 'fake signer invoked' -Encoding UTF8
$global:LASTEXITCODE = 19
'@
    Set-Content -LiteralPath $fakeSignTool -Value $fakeSignToolSource -Encoding UTF8

    $runtimeContentPath = Join-Path $bundle 'bin\searxng\app\site-packages\waitress\__init__.py'
    $runtimeManifestPath = Join-Path $bundle 'bin\searxng\RUNTIME_MANIFEST.json'
    $bundleChecksumPath = Join-Path $bundle 'SHA256SUMS.txt'
    $originalRuntimeContent = [IO.File]::ReadAllBytes($runtimeContentPath)
    $originalRuntimeManifest = [IO.File]::ReadAllBytes($runtimeManifestPath)
    $originalBundleChecksums = [IO.File]::ReadAllBytes($bundleChecksumPath)
    try {
        $mutatedContent = [byte[]]::new($originalRuntimeContent.Length + 1)
        [Array]::Copy($originalRuntimeContent, $mutatedContent, $originalRuntimeContent.Length)
        $mutatedContent[$mutatedContent.Length - 1] = 0x20
        [IO.File]::WriteAllBytes($runtimeContentPath, $mutatedContent)
        $mutatedManifest = [IO.File]::ReadAllText($runtimeManifestPath) | ConvertFrom-Json
        $nestedRecord = @($mutatedManifest.files | Where-Object { $_.path -ceq 'app/site-packages/waitress/__init__.py' })
        Assert-Equal '1' "$($nestedRecord.Count)" 'Fixture must select exactly one nested SearXNG dependency file'
        $nestedRecord[0].sha256 = (Get-FileHash -LiteralPath $runtimeContentPath -Algorithm SHA256).Hash.ToLowerInvariant()
        $mutatedManifest.runtimeInventorySha256 = Get-FixtureRuntimeInventorySha256 -Files @($mutatedManifest.files)
        [IO.File]::WriteAllText($runtimeManifestPath, (ConvertTo-Json -InputObject $mutatedManifest -Depth 16) + "`n", [Text.UTF8Encoding]::new($false))
        Write-FixtureChecksumManifest -DirectoryPath $bundle
        Assert-BundleHashManifest -DirectoryPath $bundle
        Remove-Item -LiteralPath $packEvidence -Force -ErrorAction SilentlyContinue
        [void](Invoke-ExpectFailure -ExpectedText 'file-list/content digest differs from the pinned lock' -Action {
            & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'reject-rechecksummed-searx-content' `
                -SigningMode Unsigned -Publisher 'CN=Fixture' -ExpectedBundleManifestHash $fixtureManifestHash -MakeAppxPath $fakeMakeAppx
        })
        Assert-True (-not (Test-Path -LiteralPath $packEvidence)) 'A rechecksummed nested SearXNG file must be rejected before MakeAppx.'
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $projectRoot 'reject-rechecksummed-searx-content'))) 'A rechecksummed nested SearXNG file must be rejected before MSIX output creation.'
    } finally {
        [IO.File]::WriteAllBytes($runtimeContentPath, $originalRuntimeContent)
        [IO.File]::WriteAllBytes($runtimeManifestPath, $originalRuntimeManifest)
        [IO.File]::WriteAllBytes($bundleChecksumPath, $originalBundleChecksums)
    }
    Assert-BundleHashManifest -DirectoryPath $bundle

    $rsa = [System.Security.Cryptography.RSA]::Create(2048)
    $testSubject = 'CN=Piertanova Fixture, O=Test, C=US'
    $request = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new(
        $testSubject,
        $rsa,
        [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1
    )
    $codeSigningUsages = [System.Security.Cryptography.OidCollection]::new()
    [void]$codeSigningUsages.Add([System.Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))
    $request.CertificateExtensions.Add(
        [System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($codeSigningUsages, $true)
    )
    $testCertificate = $request.CreateSelfSigned([DateTimeOffset]::UtcNow.AddMinutes(-5), [DateTimeOffset]::UtcNow.AddDays(1))
    $testPfxPath = Join-Path $ownerRoot 'fixture-signing-only.pfx'
    $testPassword = 'fixture-only-password'
    [System.IO.File]::WriteAllBytes($testPfxPath, $testCertificate.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx, $testPassword))
    $testPublisher = $testCertificate.Subject
    $testCertificate.Dispose()
    $rsa.Dispose()

    $oldEvidence = $env:PIERTANOVA_P02_PACK_EVIDENCE
    $oldSignEvidence = $env:PIERTANOVA_P02_SIGN_EVIDENCE
    $env:PIERTANOVA_P02_PACK_EVIDENCE = $packEvidence
    $env:PIERTANOVA_P02_SIGN_EVIDENCE = $signEvidence
    try {
        [void](Invoke-ExpectFailure -ExpectedText 'Publisher must be supplied explicitly' -Action {
            & $packager -SigningMode Distribution -PfxPath $testPfxPath -MakeAppxPath $fakeMakeAppx -SignToolPath $fakeSignTool
        })
        [void](Invoke-ExpectFailure -ExpectedText 'does not match the AppxManifest Publisher identity' -Action {
            & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'publisher-mismatch' `
                -SigningMode Development -Publisher 'CN=Different Publisher, O=Test, C=US' -ExpectedBundleManifestHash $fixtureManifestHash -PfxPath $testPfxPath `
                -PfxPassword $testPassword -MakeAppxPath $fakeMakeAppx -SignToolPath $fakeSignTool
        })
        Assert-True (-not (Test-Path -LiteralPath $packEvidence)) 'Publisher mismatch must fail before MakeAppx staging or signing.'
        Assert-True (-not (Test-Path -LiteralPath $signEvidence)) 'Publisher mismatch must fail before invoking the fake signer.'

        [void](Invoke-ExpectFailure -ExpectedText 'chains to a trusted root' -Action {
            & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'untrusted-distribution' `
                -SigningMode Distribution -Publisher $testPublisher -ExpectedBundleManifestHash $fixtureManifestHash `
                -PfxPath $testPfxPath -PfxPassword $testPassword `
                -MakeAppxPath $fakeMakeAppx -SignToolPath $fakeSignTool
        })
        Assert-True (-not (Test-Path -LiteralPath $packEvidence)) 'An untrusted distribution certificate must fail before MakeAppx.'
        Assert-True (-not (Test-Path -LiteralPath $signEvidence)) 'An untrusted distribution certificate must fail before invoking the fake signer.'

        & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'unsigned-msix' `
            -SigningMode Unsigned -Publisher $testPublisher -ExpectedBundleManifestHash $fixtureManifestHash -MakeAppxPath $fakeMakeAppx
        $unsignedMsix = Join-Path $projectRoot 'unsigned-msix\Piertanova-v0.5.0-x64.msix'
        Assert-True (Test-Path -LiteralPath $unsignedMsix -PathType Leaf) 'Unsigned mode must create a package without a signing certificate.'
        $evidence = Get-Content -LiteralPath $packEvidence
        Assert-True ($evidence -contains "publisher=$testPublisher") 'The supplied publisher must be written into the generated manifest.'
        Assert-True ($evidence -contains 'version=0.5.0.0') 'Three-component release version must become a four-part MSIX version.'
        Assert-True ($evidence -contains 'manifestHash=True') 'Staged MSIX checksums must include the actual generated manifest.'
        Assert-True (-not (Test-Path -LiteralPath $signEvidence)) 'Unsigned mode must not call SignTool.'

        [void](Invoke-ExpectFailure -ExpectedText 'SignTool failed with exit code 19' -Action {
            & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'sign-failure' `
                -SigningMode Development -Publisher $testPublisher -ExpectedBundleManifestHash $fixtureManifestHash `
                -PfxPath $testPfxPath -PfxPassword $testPassword `
                -MakeAppxPath $fakeMakeAppx -SignToolPath $fakeSignTool
        })
        Assert-True (Test-Path -LiteralPath $signEvidence) 'The fake SignTool failure path must be exercised.'
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $projectRoot 'sign-failure\Piertanova-v0.5.0-x64.msix'))) 'Signing failure must not publish an MSIX artifact.'

        $forbiddenCases = @(
            @{ RelativePath = 'data\logs\private.log'; Output = 'reject-logs' },
            @{ RelativePath = 'data\db\private.sqlite'; Output = 'reject-database' },
            @{ RelativePath = '.env'; Output = 'reject-dotenv' },
            @{ RelativePath = 'credentials.txt'; Output = 'reject-credentials' },
            @{ RelativePath = 'unlisted-extra.bin'; Output = 'reject-extra' },
            @{ RelativePath = 'data\flutter_assets\assets\system_prompt.txt'; Output = 'reject-asset-prompt' },
            @{ RelativePath = 'data\flutter_assets\assets\settings.json'; Output = 'reject-asset-settings' },
            @{ RelativePath = 'bin\llama\ggml-cpu-evil.dll'; Output = 'reject-cpu-backend' },
            @{ RelativePath = 'bin\searxng\app\unexpected.txt'; Output = 'reject-searx-extra'; Expected = 'extra or missing files outside its internal manifest' }
        )
        foreach ($case in $forbiddenCases) {
            $injectedPath = Join-Path $bundle $case.RelativePath
            $injectedParent = Split-Path -Parent $injectedPath
            if (-not (Test-Path -LiteralPath $injectedParent -PathType Container)) {
                New-Item -ItemType Directory -Path $injectedParent -Force | Out-Null
            }
            Write-FixtureFile -Path $injectedPath -Contents 'rechecksummed forbidden release content'
            Write-FixtureChecksumManifest -DirectoryPath $bundle
            Assert-BundleHashManifest -DirectoryPath $bundle
            Remove-Item -LiteralPath $packEvidence -Force -ErrorAction SilentlyContinue
            $caseOutput = Join-Path $projectRoot $case.Output
            $expectedText = if ($case.ContainsKey('Expected')) { $case.Expected } else { 'unapproved path' }
            [void](Invoke-ExpectFailure -ExpectedText $expectedText -Action {
                & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir $case.Output `
                    -SigningMode Unsigned -Publisher $testPublisher -ExpectedBundleManifestHash $fixtureManifestHash -MakeAppxPath $fakeMakeAppx
            })
            Assert-True (-not (Test-Path -LiteralPath $packEvidence)) "$($case.RelativePath) must be rejected before MakeAppx is invoked."
            Assert-True (-not (Test-Path -LiteralPath $caseOutput)) "$($case.RelativePath) must be rejected before MSIX output creation."
            Remove-Item -LiteralPath $injectedPath -Force
            if ($injectedParent -cne $bundle -and @(Get-ChildItem -LiteralPath $injectedParent -Force).Count -eq 0) {
                Remove-Item -LiteralPath $injectedParent -Force
            }
            Write-FixtureChecksumManifest -DirectoryPath $bundle
        }

        $allowedFileMutation = Join-Path $bundle 'FIRST_RUN.txt'
        $originalAllowedFile = [System.IO.File]::ReadAllBytes($allowedFileMutation)
        $originalChecksumFile = [System.IO.File]::ReadAllBytes((Join-Path $bundle 'SHA256SUMS.txt'))
        try {
            Add-Content -LiteralPath $allowedFileMutation -Value 'self-rechecksummed allowed-file mutation'
            Write-FixtureChecksumManifest -DirectoryPath $bundle
            Assert-BundleHashManifest -DirectoryPath $bundle
            Remove-Item -LiteralPath $packEvidence -Force -ErrorAction SilentlyContinue
            [void](Invoke-ExpectFailure -ExpectedText 'caller-supplied trusted builder SHA-256' -Action {
                & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'reject-rechecksummed-mutation' `
                    -SigningMode Unsigned -Publisher $testPublisher -ExpectedBundleManifestHash $fixtureManifestHash -MakeAppxPath $fakeMakeAppx
            })
            Assert-True (-not (Test-Path -LiteralPath $packEvidence)) 'A rechecksummed allowed-file mutation must fail before MakeAppx.'
            Assert-True (-not (Test-Path -LiteralPath (Join-Path $projectRoot 'reject-rechecksummed-mutation'))) 'A rechecksummed allowed-file mutation must fail before output creation.'
        } finally {
            [System.IO.File]::WriteAllBytes($allowedFileMutation, $originalAllowedFile)
            [System.IO.File]::WriteAllBytes((Join-Path $bundle 'SHA256SUMS.txt'), $originalChecksumFile)
        }

        $tampered = Join-Path $bundle 'FIRST_RUN.txt'
        Add-Content -LiteralPath $tampered -Value 'unlisted tampering'
        [void](Invoke-ExpectFailure -ExpectedText 'checksum mismatch' -Action {
            & $packager -Version '0.5.0' -BundleDir 'package-out\Piertanova-v0.5.0-win-x64' -OutputDir 'hash-failure' `
                -SigningMode Unsigned -Publisher $testPublisher -ExpectedBundleManifestHash $fixtureManifestHash -MakeAppxPath $fakeMakeAppx
        })
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $projectRoot 'hash-failure'))) 'Checksum mismatch must fail before MSIX output creation.'
    } finally {
        if ([string]::IsNullOrEmpty($oldEvidence)) { Remove-Item Env:\PIERTANOVA_P02_PACK_EVIDENCE -ErrorAction SilentlyContinue }
        else { $env:PIERTANOVA_P02_PACK_EVIDENCE = $oldEvidence }
        if ([string]::IsNullOrEmpty($oldSignEvidence)) { Remove-Item Env:\PIERTANOVA_P02_SIGN_EVIDENCE -ErrorAction SilentlyContinue }
        else { $env:PIERTANOVA_P02_SIGN_EVIDENCE = $oldSignEvidence }
    }

    Write-Host 'P02 release bundle fixtures passed (skip-build preflight, path/reparse containment, exact asset/runtime allowlists, rechecksummed forbidden-file rejection, exact SHA-256 coverage, publisher matching, and signing failure propagation).'
} finally {
    if ($junctionCreated -and (Test-Path -LiteralPath $junctionPath)) {
        $linkItem = Get-Item -LiteralPath $junctionPath -Force
        if (($linkItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -eq 0) {
            throw 'Fixture cleanup refused: the expected junction path is no longer a reparse point.'
        }
        [System.IO.Directory]::Delete($junctionPath)
        Assert-True (Test-Path -LiteralPath (Join-Path $outsideRoot 'guard.txt')) 'Removing the junction must leave the outside target intact.'
    }
    $resolvedOwner = [System.IO.Path]::GetFullPath((Resolve-Path -LiteralPath $ownerRoot).ProviderPath)
    $resolvedTemp = [System.IO.Path]::GetFullPath((Resolve-Path -LiteralPath ([System.IO.Path]::GetTempPath())).ProviderPath).TrimEnd('\')
    Assert-True ($resolvedOwner.StartsWith(($resolvedTemp + '\'), [System.StringComparison]::OrdinalIgnoreCase)) 'Fixture cleanup target must remain beneath the system temporary root.'
    Assert-Equal 'Private P02 release fixture root' (Get-Content -LiteralPath $ownerMarker -Raw).Trim() 'Fixture ownership marker must match before recursive cleanup'
    Remove-Item -LiteralPath $resolvedOwner -Recurse -Force
}
