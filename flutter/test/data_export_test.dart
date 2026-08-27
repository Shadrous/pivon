import 'dart:io';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/storage_stats_model.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';

void main() {
  group('StorageStatsModel Tests', () {
    test('JSON deserialization and formatted sizes', () {
      final json = {
        'document_count': 12,
        'chunk_count': 120,
        'session_count': 3,
        'message_count': 24,
        'summary_count': 4,
        'trust_domain_count': 42,
        'scheduled_task_count': 2,
        'database_size_bytes': 1572864, // 1.5 MB
      };

      final stats = StorageStatsModel.fromJson(json);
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
      const statsKb = StorageStatsModel(databaseSizeBytes: 81920); // 80 KB
      expect(statsKb.formattedDatabaseSize, '80.0 KB');

      const statsBytes = StorageStatsModel(databaseSizeBytes: 512); // 512 B
      expect(statsBytes.formattedDatabaseSize, '512 B');
    });
  });

  group('Data Export & Debug Logging Integration Tests', () {
    final bridge = RustBridgeService();

    test('Export debug log with thoughts to desktop writes valid Markdown',
        () async {
      final mockMessages = [
        {
          'role': 'user',
          'content': 'How does Piertanova manage GPU VRAM?',
        },
        {
          'role': 'assistant',
          'content':
              'Piertanova terminates the llama-server.exe process in <10ms to reclaim 100% VRAM.',
          'thought':
              'The user is asking about sub-10ms sleep recovery and VRAM safety.',
          'tools': [
            {
              'tool_name': 'rag_search',
              'arguments': {'query': 'VRAM recovery'},
              'output': 'Found 1 chunk in AGENTS.md: Sub-10ms VRAM recovery.',
            }
          ],
        },
      ];

      final logPath = await bridge.exportDebugLogToDesktop(
        sessionId: 'test_export_sess',
        messages: mockMessages,
        activeThought: 'Live pondering buffer...',
      );

      expect(logPath, isNotEmpty);
      expect(logPath.endsWith('.md'), isTrue);

      final file = File(logPath);
      expect(file.existsSync(), isTrue);

      final content = file.readAsStringSync();
      expect(content.contains('# 🪵 Piertanova Session Debug Log'), isTrue);
      expect(
          content.contains(
              'The user is asking about sub-10ms sleep recovery and VRAM safety.'),
          isTrue);
      expect(content.contains('rag_search'), isTrue);
      expect(content.contains('Live pondering buffer...'), isTrue);

      // Clean up test file
      file.deleteSync();
    });

    test('Export full backup JSON writes valid structure', () async {
      final backupPath = await bridge.exportFullBackupJson();
      expect(backupPath, isNotEmpty);
      expect(backupPath.endsWith('.json'), isTrue);

      final file = File(backupPath);
      expect(file.existsSync(), isTrue);

      final content = file.readAsStringSync();
      expect(content.contains('"version": "0.5.0"'), isTrue);
      expect(content.contains('"sessions"'), isTrue);

      // Clean up test file
      file.deleteSync();
    });

    test('Storage stats query returns non-null model', () async {
      final stats = await bridge.getStorageStats();
      expect(stats.sessionCount, greaterThanOrEqualTo(0));
      expect(stats.databaseSizeBytes, greaterThan(0));
    });
  });
}
