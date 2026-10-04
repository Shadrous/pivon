[CmdletBinding()]
param(
    [string]$SourceRoot
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SourceRoot)) {
    $SourceRoot = Join-Path $PSScriptRoot '..\flutter\lib'
}

$resolvedRoot = (Resolve-Path -LiteralPath $SourceRoot).Path
$excludedDirectory = '(?i)(^|[\\/])(generated|vendor|third_party|test|tests)([\\/]|$)'
$dartFiles = @(
    Get-ChildItem -LiteralPath $resolvedRoot -Recurse -File -Filter '*.dart' |
        Where-Object { $_.FullName -notmatch $excludedDirectory }
)
if ($dartFiles.Count -eq 0) {
    throw "No handwritten production Dart files were found under '$resolvedRoot'."
}

$rules = @(
    [pscustomobject]@{
        Name = 'legacy inference and streaming ownership'
        Pattern = 'sendMessageStreamLegacy|StreamingTagParser|_buildGroundedSystemPrompt|_extractEmbeddedToolCalls'
    }
    [pscustomobject]@{
        Name = 'legacy tool execution ownership'
        Pattern = '_execute(WebSearch|RagSearch|IndexFolder|Skill|ReadFile|WriteFile|ShellExec|Ripgrep)\b|\bToolDispatcher\b'
    }
    [pscustomobject]@{
        Name = 'direct network or network-policy ownership'
        Pattern = 'HttpClient|package:(http|dio)/|\bDio\s*\(|WebSocket\.connect|Socket\.connect|InternetAddress\.lookup|\b(ToolExecutionPolicy|InternetAccessPolicy)\b|_trustDomains'
    }
    [pscustomobject]@{
        Name = 'direct persistent storage ownership'
        Pattern = 'package:(sqflite|sqlite3|drift|isar|hive)/|\b(sqflite|sqlite3)\.open(Database)?\s*\(|\b(DriftDatabase|Isar\.open|Hive\.openBox)\b'
    }
    [pscustomobject]@{
        Name = 'scheduled-task execution ownership'
        Pattern = '\b(CronExpression|CronSchedule|CronParser|ScheduleEngine|TaskScheduler|evaluateDueTasks)\b'
    }
    [pscustomobject]@{
        Name = 'GPU telemetry ownership'
        Pattern = '\bnvidia-smi\b'
    }
    [pscustomobject]@{
        Name = 'child-process ownership outside the narrow folder-open adapter'
        Pattern = '\bProcess\.(start|run|startSync|runSync)\s*\('
    }
)

$violations = [System.Collections.Generic.List[string]]::new()
foreach ($file in $dartFiles) {
    $relativePath = $file.FullName.Substring($resolvedRoot.Length).TrimStart('\', '/')
    $relativePath = $relativePath.Replace('\', '/')
    $fileText = Get-Content -LiteralPath $file.FullName -Raw
    # This is the one Windows shell handoff for the four fixed official setup
    # URLs. Require the validated caller, its sole launcher, and exact OS call.
    $isGuardedSetupLinkLauncher = $relativePath -ieq 'main.dart' -and
        ([regex]::Matches($fileText, '\bProcess\.start\s*\(')).Count -eq 1 -and
        $fileText -match '(?s)void _openOfficialSetupLink\(Uri uri\) \{\s*if \(!isOfficialSetupLink\(uri\)\) \{.*?\breturn;\s*\}.*?unawaited\(_launchOfficialSetupLink\(uri\)\);\s*\}\s*Future<void> _launchOfficialSetupLink\(Uri uri\) async \{\s*try \{\s*await Process\.start\(\s*''rundll32\.exe'',\s*\[''url\.dll,FileProtocolHandler'', uri\.toString\(\)\],\s*\);'
    $lineNumber = 0
    foreach ($line in Get-Content -LiteralPath $file.FullName) {
        $lineNumber++
        foreach ($rule in $rules) {
            if ($line -notmatch $rule.Pattern) {
                continue
            }

            # This adapter only opens an already-selected export folder in the
            # operating-system file browser. Keep the exception tied to its
            # exact file and three executable names. ScheduledTaskModel lists
            # remain allowed in presentation widgets; this rule detects task
            # scheduling/execution owners instead of displayed DTO state.
            $isAllowedFolderOpen = $rule.Name -like 'child-process*' -and
                $relativePath -ieq 'data/services/rust_bridge_service.dart' -and
                $line.Trim() -match "^await Process\.run\('(explorer\.exe|open|xdg-open)', \[path\]\);$"
            $isAllowedSetupLinkOpen = $rule.Name -like 'child-process*' -and
                $relativePath -ieq 'main.dart' -and
                $line.Trim() -eq 'await Process.start(' -and
                $isGuardedSetupLinkLauncher
            if (-not $isAllowedFolderOpen -and -not $isAllowedSetupLinkOpen) {
                $message = "{0}:{1}: {2} [{3}]" -f @($relativePath, $lineNumber, $line.Trim(), $rule.Name)
                $violations.Add($message)
            }
        }
    }
}

if ($violations.Count -gt 0) {
    throw "Rust/Flutter bridge boundary violations detected:`n$($violations -join "`n")"
}

Write-Output "Bridge boundary check passed ($($dartFiles.Count) handwritten production Dart files inspected)."
