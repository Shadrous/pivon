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

    test('ContextStats utilization ratio calculation', () {
      const stats = ContextStats(
        sessionId: 'sess_123',
        sessionTitle: 'Test Session',
        isSummarizing: false,
        totalContext: 16384,
        generationReserve: 4096,
        totalBranchMessages: 10,
        assembledTokens: 8192,
        injectedMemoryChunks: 1,
        summaryCount: 1,
      );

      expect(stats.utilizationRatio, 0.5);
    });
  });
}
