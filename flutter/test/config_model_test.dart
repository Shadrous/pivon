import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';

void main() {
  group('PiertanovaConfig Tests', () {
    test('Default config properties match specification', () {
      const config = PiertanovaConfig();
      expect(config.contextLength, 16384);
      expect(config.maxTokens, 4096);
      expect(config.temperature, 0.7);
      expect(config.disableThinking, isFalse);
      expect(config.internetEnabled, isTrue);
      expect(config.hotkeySummon, 'Ctrl + Shift + Space');
      expect(config.hotkeyDock, 'Ctrl + D');
    });

    test('CopyWith updates thinking and internet toggles', () {
      const config = PiertanovaConfig();
      final updated = config.copyWith(
        disableThinking: true,
        internetEnabled: false,
        contextLength: 32768,
      );

      expect(updated.disableThinking, isTrue);
      expect(updated.internetEnabled, isFalse);
      expect(updated.contextLength, 32768);
      expect(updated.hotkeySummon, 'Ctrl + Shift + Space');
    });

    test('JSON serialization roundtrip', () {
      const config = PiertanovaConfig(
        contextLength: 32768,
        thinkingLevel: 3,
        allowExperimentalOverride: true,
      );

      final json = config.toJson();
      final deserialized = PiertanovaConfig.fromJson(json);

      expect(deserialized.contextLength, 32768);
      expect(deserialized.thinkingLevel, 3);
      expect(deserialized.allowExperimentalOverride, isTrue);
    });
  });
}
