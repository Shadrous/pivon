import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/bridge/generated/bridge.dart';
import 'package:piertanova/bridge/generated/frb_generated.dart';

void main() {
  test('generated Rust bridge loads the persisted configuration', () async {
    final candidates = [
      File('../rust/target/release/piertanova_api.dll'),
      File('../rust/target/debug/piertanova_api.dll'),
    ];
    final dll = candidates.firstWhere((file) => file.existsSync());

    await RustLib.init(externalLibrary: ExternalLibrary.open(dll.path));
    final config = getBridgeConfig();

    expect(config.modelFile, isNotEmpty);
    expect(config.serverHost, '127.0.0.1');
  });
}
