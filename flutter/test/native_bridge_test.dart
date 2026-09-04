import 'dart:io';
import 'dart:convert';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/bridge/generated/bridge.dart';
import 'package:piertanova/bridge/generated/frb_generated.dart';

void main() {
  setUpAll(() async {
    final candidates = [
      File('../rust/target/release/piertanova_api.dll'),
      File('../rust/target/debug/piertanova_api.dll'),
    ];
    final dll = candidates.firstWhere(
      (file) => file.existsSync(),
      orElse: () => throw StateError(
        'Rust bridge DLL not found. Run scripts/test_flutter.ps1 first.',
      ),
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
    expect(tools.length, 16);
    expect(
      tools
          .map((tool) => (tool as Map<String, dynamic>)['function'])
          .whereType<Map<String, dynamic>>()
          .map((function) => function['name']),
      contains('web_search'),
    );

    final storage =
        jsonDecode(getBridgeStorageStatsJson()) as Map<String, dynamic>;
    expect(storage['database_size_bytes'], isA<int>());
    expect(jsonDecode(scanBridgeModelsJson()), isA<List<dynamic>>());
  });
}
