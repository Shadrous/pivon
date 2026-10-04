import 'dart:io';
import 'dart:convert';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart' as p;
import 'package:piertanova/bridge/generated/bridge.dart';
import 'package:piertanova/bridge/generated/frb_generated.dart';

String _canonicalPath(FileSystemEntity entity) =>
    entity.resolveSymbolicLinksSync();

String _normalizedPath(String path) => p
    .normalize(path)
    .replaceAll('\\', '/')
    .replaceFirst(RegExp(r'^//\?/'), '')
    .toLowerCase();

void _expectSamePath(String actual, String expected, String description) {
  if (_normalizedPath(actual) != _normalizedPath(expected)) {
    throw StateError('$description must be $expected; found $actual.');
  }
}

void main() {
  setUpAll(() async {
    final testDllPath = Platform.environment['PIERTANOVA_BRIDGE_TEST_DLL'];
    final testRootPath = Platform.environment['PIERTANOVA_BRIDGE_TEST_ROOT'];
    final testDataPath = Platform.environment['PIERTANOVA_TEST_DATA_DIR'];
    if (testDllPath == null || testRootPath == null || testDataPath == null) {
      throw StateError(
        'Isolated bridge-test paths are missing. Run scripts/test_flutter.ps1.',
      );
    }
    if (testDllPath.isEmpty || testRootPath.isEmpty || testDataPath.isEmpty) {
      throw StateError(
        'Isolated bridge-test paths are empty. Run scripts/test_flutter.ps1.',
      );
    }
    final validatedDllPath = testDllPath;
    final validatedRootPath = testRootPath;
    final validatedDataPath = testDataPath;

    final testRoot = _canonicalPath(Directory(validatedRootPath));
    final tempRoot = _canonicalPath(Directory.systemTemp);
    _expectSamePath(
      p.dirname(testRoot),
      tempRoot,
      'Bridge-test root parent',
    );
    if (!p.basename(testRoot).startsWith('piertanova-flutter-tests-')) {
      throw StateError(
          'Bridge-test root is not a unique private test directory.');
    }

    final expectedDataPath =
        _canonicalPath(Directory(p.join(testRoot, 'data')));
    final testData = _canonicalPath(Directory(validatedDataPath));
    _expectSamePath(testData, expectedDataPath, 'Bridge-test data root');

    final dll = File(validatedDllPath);
    if (!dll.existsSync()) {
      throw StateError('Isolated bridge-test DLL not found: ${dll.path}');
    }
    final expectedDllPath = _canonicalPath(
      File(p.join(testRoot, 'rust-target', 'release', 'piertanova_api.dll')),
    );
    _expectSamePath(
      _canonicalPath(dll),
      expectedDllPath,
      'Bridge-test DLL',
    );

    await RustLib.init(externalLibrary: ExternalLibrary.open(dll.path));
  });

  test('generated Rust bridge loads the persisted configuration', () async {
    final config = getBridgeConfig();

    expect(config.modelFile, isNotEmpty);
    expect(config.serverHost, '127.0.0.1');
  });

  test('generated bridge exposes Rust-owned read models', () {
    final configJson =
        jsonDecode(getBridgeConfigJson()) as Map<String, dynamic>;
    expect(configJson['model_file'], isNotEmpty);
    expect(configJson.containsKey('thinking_level'), isTrue);
    expect(configJson.containsKey('start_with_windows'), isTrue);

    final testDataRoot = _canonicalPath(
      Directory(Platform.environment['PIERTANOVA_TEST_DATA_DIR']!),
    );
    _expectSamePath(
      _canonicalPath(Directory(configJson['data_dir'] as String)),
      testDataRoot,
      'Bridge configuration data root',
    );

    final sessions = jsonDecode(listBridgeSessionsJson()) as List<dynamic>;
    expect(sessions, isA<List<dynamic>>());

    final hardware =
        jsonDecode(getBridgeHardwareProfileJson()) as Map<String, dynamic>;
    expect(hardware['telemetry_available'], isA<bool>());
    if (hardware['telemetry_available'] == true) {
      expect(hardware['vram_total_mb'], greaterThan(0));
    } else {
      expect(hardware['vram_total_mb'], 0);
      expect(hardware['safe_limit'], 0);
    }

    final tools = jsonDecode(getBridgeToolDefinitionsJson()) as List<dynamic>;
    final toolNames = tools
        .map((tool) => (tool as Map<String, dynamic>)['function'])
        .whereType<Map<String, dynamic>>()
        .map((function) => function['name'])
        .toList();
    expect(toolNames.toSet().length, toolNames.length);
    expect(
        toolNames,
        unorderedEquals([
          'cancel_scheduled_task',
          'find_skills',
          'hardware_diagnostics',
          'install_skill',
          'knowledge_search',
          'list_scheduled_tasks',
          'memory',
          'read_file',
          'read_skills',
          'ripgrep_search',
          'schedule_task',
          'search',
          'shell_exec',
          'write_file',
        ]));

    final storage =
        jsonDecode(getBridgeStorageStatsJson()) as Map<String, dynamic>;
    expect(storage['database_size_bytes'], isA<int>());
    expect(jsonDecode(scanBridgeModelsJson()), isA<List<dynamic>>());
  });

  test('domain preference bridge replaces, reloads, and clears one domain', () {
    const domain = 'q03-source-preference.example';
    dynamic setResult(int? preference) => jsonDecode(
        setBridgeDomainPreferenceJson(domain: domain, preference: preference));

    expect(setResult(1), containsPair('domain', domain));
    expect(getBridgeDomainPreferencesJson(), contains(domain));
    expect(setResult(-1), containsPair('preference', -1));
    final current = jsonDecode(getBridgeDomainPreferencesJson()) as List;
    final record = current
        .cast<Map<String, dynamic>>()
        .singleWhere((entry) => entry['domain'] == domain);
    expect(record['preference'], -1);
    expect(setResult(null), isNull);
    final afterClear = jsonDecode(getBridgeDomainPreferencesJson()) as List;
    expect(afterClear.where((entry) => entry['domain'] == domain), isEmpty);
  });

  test('generated bridge rejects an unknown model preset before I/O', () async {
    await expectLater(
      startBridgeModelDownloadJson(presetId: 'not_a_model_preset'),
      throwsA(isA<Exception>()),
    );
  });
}
