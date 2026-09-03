import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/storage_stats_model.dart';

void main() {
  group('StorageStatsModel Tests', () {
    test('JSON deserialization and formatted sizes', () {
      const stats = StorageStatsModel(
        documentCount: 12,
        chunkCount: 120,
        sessionCount: 3,
        messageCount: 24,
        summaryCount: 4,
        trustDomainCount: 42,
        scheduledTaskCount: 2,
        databaseSizeBytes: 1572864,
      );

      expect(stats.documentCount, 12);
      expect(stats.chunkCount, 120);
      expect(stats.sessionCount, 3);
      expect(stats.messageCount, 24);
      expect(stats.summaryCount, 4);
      expect(stats.trustDomainCount, 42);
      expect(stats.scheduledTaskCount, 2);
      expect(stats.databaseSizeBytes, 1572864);
      expect(stats.formattedDatabaseSize, '1.50 MB');
    });

    test('Small database byte formatting', () {
      const statsKb = StorageStatsModel(databaseSizeBytes: 81920);
      const statsBytes = StorageStatsModel(databaseSizeBytes: 512);

      expect(statsKb.formattedDatabaseSize, '80.0 KB');
      expect(statsBytes.formattedDatabaseSize, '512 B');
    });
  });
}
