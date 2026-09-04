import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/session_model.dart';

void main() {
  group('Session & ContextStats Tests', () {
    test('SessionRecord JSON roundtrip', () {
      final session = SessionRecord(
        id: 'sess_123',
        title: 'Feature Refactor',
        isSummarizing: true,
        createdAt: 1700000000,
        updatedAt: 1700001000,
      );

      final json = session.toJson();
      final deserialized = SessionRecord.fromJson(json);

      expect(deserialized.id, 'sess_123');
      expect(deserialized.title, 'Feature Refactor');
      expect(deserialized.isSummarizing, isTrue);
    });

    test('ContextStats JSON deserialization with full partitions', () {
      final json = {
        'session_id': 'sess_123',
        'session_title': 'Test Session',
        'is_summarizing': false,
        'total_context': 16384,
        'generation_reserve': 4096,
        'total_branch_messages': 10,
        'system_tokens': 362,
        'skills_tokens': 108,
        'convo_tokens': 1200,
        'summary_tokens': 400,
        'injected_tokens': 300,
        'assembled_tokens': 2262,
        'injected_memory_chunks': 1,
        'summary_count': 1,
      };

      final stats = ContextStats.fromJson(json);

      expect(stats.systemTokens, 362);
      expect(stats.skillsTokens, 108);
      expect(stats.convoTokens, 1200);
      expect(stats.summaryTokens, 400);
      expect(stats.injectedTokens, 300);
      expect(stats.assembledTokens, 2262);
      expect(stats.totalContext, 16384);
      expect(stats.utilizationRatio, closeTo(2262 / 16384, 0.001));
    });

    test('ContextStats preserves unavailable totalContext telemetry', () {
      final nullContext = ContextStats.fromJson({});
      expect(nullContext.totalContext, 0);

      final zeroContext = ContextStats.fromJson({'total_context': 0});
      expect(zeroContext.totalContext, 0);
    });
  });
}
