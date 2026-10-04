import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';

void main() {
  test('scheduled task preserves durable run outcome fields', () {
    final task = ScheduledTaskModel.fromJson({
      'id': 'task-1',
      'task_type': 'reminder',
      'schedule_type': 'once',
      'schedule_expr': 'TZ=Europe/Istanbul;2026-09-22T18:00:00',
      'next_run_at': 1,
      'payload': 'remember',
      'description': 'Reminder',
      'enabled': false,
      'created_at': 1,
      'last_run_status': 'needs-review',
      'last_result': null,
      'last_error': 'delivery was not acknowledged',
      'last_transcript_ref': 'session:task-1/run:1',
      'needs_attention': true,
    });

    expect(task.lastRunStatus, 'needs-review');
    expect(task.lastError, 'delivery was not acknowledged');
    expect(task.lastTranscriptRef, 'session:task-1/run:1');
    expect(task.needsAttention, isTrue);
  });

  group('PiertanovaConfig Tests', () {
    test('Default config properties match specification', () {
      const config = PiertanovaConfig();
      expect(config.contextLength, 16384);
      expect(config.maxTokens, 4096);
      expect(config.explicitMemoryTokenCap, 512);
      expect(config.conversationMemoryLearningEnabled, isFalse);
      expect(config.temperature, 0.7);
      expect(config.disableThinking, isTrue);
      expect(config.internetEnabled, isTrue);
      expect(config.hotkeySummon, 'Ctrl + Shift + Space');
      expect(config.hotkeyDock, 'Ctrl + D');
    });

    test('default prompts describe local inference and optional online tools',
        () {
      const availability =
          "local inference and storage. Optional online tools are controlled by the user's enforced offline setting.";
      expect(const PiertanovaConfig().systemPrompt, contains(availability));
      expect(PiertanovaConfig.fromJson({}).systemPrompt, contains(availability));
      expect(const PiertanovaConfig().systemPrompt, contains('MUST call'));
      expect(PiertanovaConfig.fromJson({}).systemPrompt, contains('MUST call'));
    });

    test('CopyWith updates thinking and internet toggles', () {
      const config = PiertanovaConfig();
      final updated = config.copyWith(
        disableThinking: true,
        internetEnabled: false,
        contextLength: 32768,
        explicitMemoryTokenCap: 256,
      );

      expect(updated.disableThinking, isTrue);
      expect(updated.internetEnabled, isFalse);
      expect(updated.contextLength, 32768);
      expect(updated.explicitMemoryTokenCap, 256);
      expect(updated.hotkeySummon, 'Ctrl + Shift + Space');
    });

    test('JSON serialization roundtrip', () {
      const config = PiertanovaConfig(
        contextLength: 32768,
        thinkingLevel: 3,
        explicitMemoryTokenCap: 1024,
        allowExperimentalOverride: true,
      );

      final json = config.toJson();
      final deserialized = PiertanovaConfig.fromJson(json);

      expect(deserialized.contextLength, 32768);
      expect(deserialized.thinkingLevel, 3);
      expect(deserialized.explicitMemoryTokenCap, 1024);
      expect(json['explicit_memory_token_cap'], 1024);
      expect(deserialized.allowExperimentalOverride, isTrue);
    });

    test('older JSON defaults explicit memory cap', () {
      final config = PiertanovaConfig.fromJson({
        'context_length': 8192,
      });
      expect(config.explicitMemoryTokenCap, 512);
      expect(config.toJson()['explicit_memory_token_cap'], 512);
    });

    test('conversation memory learning is opt-in and survives copy and JSON',
        () {
      const defaults = PiertanovaConfig();
      expect(defaults.conversationMemoryLearningEnabled, isFalse);
      final enabled =
          defaults.copyWith(conversationMemoryLearningEnabled: true);
      expect(enabled.conversationMemoryLearningEnabled, isTrue);

      final decoded = PiertanovaConfig.fromJson(enabled.toJson());
      expect(decoded.conversationMemoryLearningEnabled, isTrue);
      expect(
          PiertanovaConfig.fromJson({'context_length': 8192})
              .conversationMemoryLearningEnabled,
          isFalse);
    });

    test('DaemonSettings default and serialization test', () {
      const daemon = DaemonSettings();
      expect(daemon.autoSleepEnabled, isTrue);
      expect(daemon.sleepInactivityMinutes, 5);
      expect(daemon.heavyLoadSleepEnabled, isTrue);
      expect(daemon.vramRetryDelayMinutes, 15);

      final custom = daemon.copyWith(
        vramRetryDelayMinutes: 30,
        sleepInactivityMinutes: 10,
      );
      expect(custom.vramRetryDelayMinutes, 30);
      expect(custom.sleepInactivityMinutes, 10);

      final json = custom.toJson();
      final parsed = DaemonSettings.fromJson(json);
      expect(parsed.vramRetryDelayMinutes, 30);
      expect(parsed.sleepInactivityMinutes, 10);
    });
  });
}
