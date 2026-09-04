import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/hardware_model.dart';

void main() {
  group('HardwareProfile Tests', () {
    test('Safe context bounds calculation format', () {
      expect(HardwareProfile.formatTokens(4096), '4K');
      expect(HardwareProfile.formatTokens(8192), '8K');
      expect(HardwareProfile.formatTokens(16384), '16K');
      expect(HardwareProfile.formatTokens(32768), '32K');
      expect(HardwareProfile.formatTokens(65536), '64K');
    });

    test('HardwareProfile default values structure and bounds', () {
      const profile = HardwareProfile(
        gpuName: 'Local System Accelerator',
        telemetryAvailable: true,
        vramTotalMb: 6144,
        modelWeightMb: 2680,
        safeContextSteps: [4096, 8192, 16384, 32768],
        safeLimit: 32768,
        defaultContext: 16384,
      );

      expect(profile.vramTotalMb, 6144);
      expect(profile.safeLimit, 32768);
      expect(profile.defaultContext, 16384);
      expect(profile.safeContextSteps, contains(16384));
      expect(profile.safeContextSteps, contains(32768));
    });

    test('SystemStatus telemetry deserialization', () {
      final json = {
        'is_model_loaded': true,
        'active_streams_count': 1,
        'vram_allocated_mb': 3730,
        'context_tokens_used': 1024,
        'is_summarizing': false,
        'safe_limit_tokens': 32768,
      };

      final status = SystemStatus.fromJson(json);
      expect(status.isModelLoaded, isTrue);
      expect(status.vramAllocatedMb, 3730);
      expect(status.safeLimitTokens, 32768);
    });
  });
}
