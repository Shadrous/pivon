$ErrorActionPreference = 'Stop'

$flutterRoot = Join-Path $PSScriptRoot '..\flutter\lib\data\services\rust_bridge_service.dart'
$patterns = @(
    'sendMessageStreamLegacy',
    '_execute(WebSearch|RagSearch|IndexFolder|Skill|ReadFile|WriteFile|ShellExec|Ripgrep)',
    'StreamingTagParser',
    '_buildGroundedSystemPrompt',
    'Process\.start',
    'HttpClient',
    'nvidia-smi',
    '_trustDomains',
    '_scheduledTasks'
)

$matches = foreach ($pattern in $patterns) {
    rg --line-number --hidden --glob '*.dart' $pattern $flutterRoot 2>$null
}

if ($matches) {
    Write-Error "Rust/Flutter bridge boundary violation detected:`n$($matches -join "`n")"
}

Write-Host 'Bridge boundary check passed.'
