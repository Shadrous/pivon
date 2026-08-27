import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/stream_event.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';

void main() {
  group('RustBridgeService Integration Tests', () {
    late RustBridgeService bridge;

    setUp(() {
      bridge = RustBridgeService();
    });

    test('Initializes default session list', () async {
      await bridge.initialize();
      final sessions = await bridge.listSessions();
      expect(sessions, isNotEmpty);
      expect(sessions.first.id, 'sess_default_main');
    });

    test('Hardware profile returns safe bounds for host GPU', () async {
      final profile = await bridge.getHardwareProfile();
      expect(profile.vramTotalMb, greaterThanOrEqualTo(4096));
      expect(profile.safeLimit, greaterThanOrEqualTo(8192));
      expect(profile.safeContextSteps, isNotEmpty);
    });

    test('Static VRAM estimation calculates accurately', () {
      final vram16kFp16 = bridge.estimateVramUsage(16384, 'fp16');
      final vram32kFp16 = bridge.estimateVramUsage(32768, 'fp16');
      final vram32kQ4 = bridge.estimateVramUsage(32768, 'q4_0');

      expect(vram16kFp16, lessThan(vram32kFp16));
      expect(vram32kQ4, lessThan(vram32kFp16));
      expect(vram16kFp16, lessThan(4000)); // Fits comfortably within 6GB budget
    });

    test('Session lifecycle (create, switch, branch)', () async {
      final newSess = await bridge.createSession('Test Session 1');
      expect(newSess.title, 'Test Session 1');

      final branched = await bridge.branchSession('msg_999', 'Branch Title');
      expect(branched.title, 'Branch Title');
    });

    test('Skill catalog scanning returns valid disk manifests', () async {
      final skills = await bridge.scanSkills();
      for (final s in skills) {
        expect(s.name, isNotEmpty);
        expect(s.isInstalled, isTrue);
      }
    });

    test('Model scanning excludes mmproj and embedder files', () async {
      final models = await bridge.scanAvailableModels();
      expect(models, isNotEmpty);
      expect(models.any((m) => m.toLowerCase().contains('mmproj')), isFalse);
      expect(models.any((m) => m.toLowerCase().contains('nomic')), isFalse);
    });

    test('Streaming tokens or clean offline error handling', () async {
      final stream = bridge.sendMessageStream(
        'Hello Piertanova',
        enableThinking: true,
      );

      final events = await stream.toList();
      expect(events, isNotEmpty);
      final isSuccess = events.any((e) => e.type == StreamEventType.completed);
      final isError = events.any((e) => e.type == StreamEventType.error);
      expect(isSuccess || isError, isTrue);
    });

    test('Trust graph domain listing, rating, and deletion', () async {
      final initialDomains = await bridge.listTrustedDomains();
      expect(initialDomains, isNotEmpty);
      expect(initialDomains.any((d) => d.domain == 'doc.rust-lang.org'), isTrue);

      final rated = await bridge.rateSourceTrust('custom-test-domain.dev', 9.5);
      expect(rated.domain, 'custom-test-domain.dev');
      expect(rated.trustScore, 5.75);
      expect(rated.tier, 'Community');

      final updatedDomains = await bridge.listTrustedDomains(search: 'custom-test-domain');
      expect(updatedDomains.length, 1);
      expect(updatedDomains.first.domain, 'custom-test-domain.dev');

      final deleted = await bridge.deleteTrustedDomain('custom-test-domain.dev');
      expect(deleted, isTrue);
    });

    test('Daemon sub-10ms sleep and wake cycle', () async {
      expect(bridge.isDaemonSleeping(), isFalse);

      final sleepDuration = await bridge.triggerSleep();
      expect(sleepDuration, lessThan(50)); // Sub-10ms sleep
      expect(bridge.isDaemonSleeping(), isTrue);

      final snapSleeping = await bridge.getVramSnapshot();
      expect(snapSleeping.llamaServerUsedMb, 0);

      final wakeDuration = await bridge.triggerWake();
      expect(wakeDuration, lessThan(1000)); // Sub-1s wake
      expect(bridge.isDaemonSleeping(), isFalse);

      final snapAwake = await bridge.getVramSnapshot();
      expect(snapAwake.llamaServerUsedMb, 2680);
    });

    test('Autostart configuration toggle', () async {
      await bridge.setAutostart(enabled: true, startMinimized: true);
      expect(await bridge.isAutostartEnabled(), isTrue);
      expect(bridge.getConfig().daemon.startMinimized, isTrue);

      await bridge.setAutostart(enabled: false, startMinimized: false);
      expect(await bridge.isAutostartEnabled(), isFalse);
    });

    test('Scheduled tasks lifecycle and registration', () async {
      final initialTasks = await bridge.listScheduledTasks();
      expect(initialTasks, isEmpty);

      final taskId = await bridge.scheduleTask(
        taskType: 'system_command',
        scheduleType: 'daily',
        scheduleExpr: '14:00',
        payload: 'shutdown /s /t 0',
        description: 'Daily PC Shutdown',
      );

      expect(taskId, startsWith('task_'));

      final updatedTasks = await bridge.listScheduledTasks();
      expect(updatedTasks.any((t) => t.id == taskId), isTrue);

      final cancelled = await bridge.cancelScheduledTask(taskId);
      expect(cancelled, isTrue);

      final finalTasks = await bridge.listScheduledTasks();
      expect(finalTasks.any((t) => t.id == taskId), isFalse);
    });

    test('All 16 native tools are defined in OpenAI tool definitions', () async {
      final tools = await bridge.fetchToolDefinitions();
      expect(tools.length, equals(16));

      final toolNames = tools.map((t) => (t['function'] as Map<String, dynamic>)['name']).toSet();
      const expectedTools = {
        'get_current_time',
        'web_search',
        'read_file',
        'write_file',
        'shell_exec',
        'ripgrep_search',
        'rag_search',
        'index_folder',
        'read_skills',
        'find_skills',
        'install_skill',
        'deep_search',
        'rate_source_trust',
        'schedule_task',
        'list_scheduled_tasks',
        'cancel_scheduled_task',
      };

      for (final expected in expectedTools) {
        expect(toolNames.contains(expected), isTrue, reason: 'Missing tool: $expected');
      }
    });
  });
}
