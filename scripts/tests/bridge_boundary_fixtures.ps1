$ErrorActionPreference = 'Stop'

$checker = Join-Path $PSScriptRoot '..\check_bridge_boundary.ps1'
$tempRoot = [System.IO.Path]::GetTempPath().TrimEnd('\', '/')
$fixtureRoot = Join-Path $tempRoot ("piertanova-bridge-boundary-fixtures-{0}" -f [Guid]::NewGuid().ToString('N'))
$resolvedFixtureRoot = $null

try {
    New-Item -ItemType Directory -Path $fixtureRoot | Out-Null
    $resolvedFixtureRoot = (Resolve-Path -LiteralPath $fixtureRoot).Path

    $forbiddenRoot = Join-Path $fixtureRoot 'forbidden\lib'
    $allowedRoot = Join-Path $fixtureRoot 'allowed\lib'
    $forbiddenPath = Join-Path $forbiddenRoot 'data\services\legacy_service.dart'
    $allowedPath = Join-Path $allowedRoot 'data\services\rust_bridge_service.dart'
    $allowedSetupPath = Join-Path $allowedRoot 'main.dart'
    $unguardedSetupPath = Join-Path $forbiddenRoot 'main.dart'
    New-Item -ItemType Directory -Path (Split-Path -Parent $forbiddenPath) -Force | Out-Null
    New-Item -ItemType Directory -Path (Split-Path -Parent $allowedPath) -Force | Out-Null

    @'
class LegacyOwners {
  final parser = StreamingTagParser();
  final dispatcher = _executeWebSearch;
  final policy = ToolExecutionPolicy();
  final client = HttpClient();
  final database = sqflite.openDatabase('local.db');
  final tasks = evaluateDueTasks();
}
'@ | Set-Content -LiteralPath $forbiddenPath -Encoding utf8

    $forbiddenOutput = ''
    try {
        & $checker -SourceRoot $forbiddenRoot | Out-Null
    } catch {
        $forbiddenOutput = $_.ToString()
    }
    if ([string]::IsNullOrWhiteSpace($forbiddenOutput)) {
        throw 'The checker accepted a fixture containing duplicate inference, tool, network-policy, storage, and scheduler owners.'
    }
    foreach ($owner in @(
        'legacy inference and streaming ownership',
        'legacy tool execution ownership',
        'direct network or network-policy ownership',
        'direct persistent storage ownership',
        'scheduled-task execution ownership'
    )) {
        if ($forbiddenOutput -notmatch [regex]::Escape($owner)) {
            throw "The forbidden fixture did not report expected owner '$owner'.`n$forbiddenOutput"
        }
    }

    @'
class FolderOpener {
  Future<void> open(String path) async {
    await Process.run('explorer.exe', [path]);
    await Process.run('open', [path]);
    await Process.run('xdg-open', [path]);
  }
}
'@ | Set-Content -LiteralPath $allowedPath -Encoding utf8

    @'
void _openOfficialSetupLink(Uri uri) {
  if (!isOfficialSetupLink(uri)) {
    return;
  }
  unawaited(_launchOfficialSetupLink(uri));
}
Future<void> _launchOfficialSetupLink(Uri uri) async {
  try {
    await Process.start(
      'rundll32.exe',
      ['url.dll,FileProtocolHandler', uri.toString()],
    );
  } catch (_) {}
}
'@ | Set-Content -LiteralPath $allowedSetupPath -Encoding utf8

    @'
Future<void> _launchOfficialSetupLink(Uri uri) async {
  await Process.start(
    'rundll32.exe',
    ['url.dll,FileProtocolHandler', uri.toString()],
  );
}
'@ | Set-Content -LiteralPath $unguardedSetupPath -Encoding utf8

    $unguardedOutput = ''
    try {
        & $checker -SourceRoot $forbiddenRoot | Out-Null
    } catch {
        $unguardedOutput = $_.ToString()
    }
    if ($unguardedOutput -notmatch 'main.dart:2: await Process.start\(') {
        throw "The checker accepted an unguarded setup link launcher.`n$unguardedOutput"
    }

    $allowedOutput = & $checker -SourceRoot $allowedRoot 2>&1 | Out-String
    if ($allowedOutput -notmatch 'Bridge boundary check passed') {
        throw "The checker rejected the narrow operating-system folder-open adapter.`n$allowedOutput"
    }

    Write-Host 'Bridge boundary fixtures passed (duplicate owners and unguarded link launcher rejected; narrow OS handoffs allowed).'
} finally {
    if ($null -ne $resolvedFixtureRoot) {
        $resolvedParent = Split-Path -Parent $resolvedFixtureRoot
        if ($resolvedParent -ieq $tempRoot -and (Split-Path -Leaf $resolvedFixtureRoot) -like 'piertanova-bridge-boundary-fixtures-*') {
            Remove-Item -LiteralPath $resolvedFixtureRoot -Recurse -Force
        }
    }
}
