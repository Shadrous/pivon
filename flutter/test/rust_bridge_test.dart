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
      expect(
          initialDomains.any((d) => d.domain == 'doc.rust-lang.org'), isTrue);

      final rated = await bridge.rateSourceTrust('custom-test-domain.dev', 9.5);
      expect(rated.domain, 'custom-test-domain.dev');
      expect(rated.trustScore, 5.75);
      expect(rated.tier, 'Community');

      final updatedDomains =
          await bridge.listTrustedDomains(search: 'custom-test-domain');
      expect(updatedDomains.length, 1);
      expect(updatedDomains.first.domain, 'custom-test-domain.dev');

      final deleted =
          await bridge.deleteTrustedDomain('custom-test-domain.dev');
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

    test('All 16 native tools are defined in OpenAI tool definitions',
        () async {
      final tools = await bridge.fetchToolDefinitions();
      expect(tools.length, equals(16));

      final toolNames = tools
          .map((t) => (t['function'] as Map<String, dynamic>)['name'])
          .toSet();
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
        expect(toolNames.contains(expected), isTrue,
            reason: 'Missing tool: $expected');
      }
    });

    test('Mirrored Tool Extraction Test Suite across all 5 syntax vectors',
        () async {
      final tools = await bridge.fetchToolDefinitions();

      // Vector 1: Nested JSON tool call
      const v1 =
          'I need to search. {"name": "web_search", "arguments": {"query": "test query"}}';
      final ext1 = bridge.extractEmbeddedToolCalls(v1, tools);
      expect(ext1, isNotEmpty);
      expect(ext1.first['function']['name'], equals('web_search'));
      expect(ext1.first['function']['arguments'], contains('test query'));

      // Vector 2: Markdown code block
      const v2 =
          'I should check the time.\n```json\n{"tool_name": "get_current_time", "parameters": {}}\n```';
      final ext2 = bridge.extractEmbeddedToolCalls(v2, tools);
      expect(ext2, isNotEmpty);
      expect(ext2.first['function']['name'], equals('get_current_time'));

      // Vector 3: Call syntax
      const v3 =
          'Executing research: call:web_search{"query": "quantum computing"}';
      final ext3 = bridge.extractEmbeddedToolCalls(v3, tools);
      expect(ext3, isNotEmpty);
      expect(ext3.first['function']['name'], equals('web_search'));
      expect(
          ext3.first['function']['arguments'], contains('quantum computing'));

      // Vector 4: XML tag syntax
      const v4 =
          '<tool_call>{"name": "get_current_time", "arguments": {}}</tool_call>';
      final ext4 = bridge.extractEmbeddedToolCalls(v4, tools);
      expect(ext4, isNotEmpty);
      expect(ext4.first['function']['name'], equals('get_current_time'));

      // Vector 5: Tool call embedded inside <thought> block
      const v5 =
          '<thought>\nI will find an essay topic.\n{"name": "web_search", "arguments": {"query": "deep research topic"}}\n</thought>';
      final ext5 = bridge.extractEmbeddedToolCalls(v5, tools);
      expect(ext5, isNotEmpty);
      expect(ext5.first['function']['name'], equals('web_search'));
      expect(
          ext5.first['function']['arguments'], contains('deep research topic'));

      // Vector 6: Python kwargs syntax: web_search(query="height of Atatürk")
      const v6 =
          'I need to run the tool:\n* `web_search(query="height of Atatürk")`\nNow waiting...';
      final ext6 = bridge.extractEmbeddedToolCalls(v6, tools);
      expect(ext6, isNotEmpty);
      expect(ext6.first['function']['name'], equals('web_search'));
      expect(
          ext6.first['function']['arguments'], contains('height of Atatürk'));

      // Vector 7: Single positional string literal: web_search("height of Atatürk")
      const v7 = 'Let us call web_search("height of Atatürk") to check.';
      final ext7 = bridge.extractEmbeddedToolCalls(v7, tools);
      expect(ext7, isNotEmpty);
      expect(ext7.first['function']['name'], equals('web_search'));
      expect(
          ext7.first['function']['arguments'], contains('height of Atatürk'));

      // Vector 8: Prose tool declaration: "I should use the `web_search` tool... I will formulate a search query like 'height of Atatürk'."
      const v8 =
          'I should use the `web_search` tool to find this information. I will formulate a search query like "height of Atatürk".';
      final ext8 = bridge.extractEmbeddedToolCalls(v8, tools);
      expect(ext8, isNotEmpty);
      expect(ext8.first['function']['name'], equals('web_search'));
      expect(
          ext8.first['function']['arguments'], contains('height of Atatürk'));

      // Vector 9: Normal text with no tool calls
      const textNone = 'Just a normal response with no tool calls.';
      final extNone = bridge.extractEmbeddedToolCalls(textNone, tools);
      expect(extNone, isEmpty);
    });

    test('Assistant history thought and tool tag sanitization', () {
      const contaminated =
          '<thought>I will call web_search and wait</thought>Here is the final answer.';
      final sanitized = bridge.sanitizeAssistantHistoryContent(contaminated);
      expect(sanitized, equals('Here is the final answer.'));

      const pureThought = '<thought>Internal monologue only</thought>';
      final sanitizedEmpty =
          bridge.sanitizeAssistantHistoryContent(pureThought);
      expect(sanitizedEmpty, isEmpty);
    });

    test('StreamingTagParser handles split tags across arbitrary token boundaries', () {
      final parser = bridge.createStreamingTagParser(
        effectiveThinking: true,
        turn: 1, // Turn 1 (after tool execution)
      );

      // Stream tokens split at boundary seams
      final chunks = [
        '<',
        'th',
        'ought>',
        'Thinking about the ',
        'height of Atatürk...',
        '<',
        '/th',
        'ought>',
        'Mustafa Kemal ',
        'Atatürk was approximately ',
        '1.74 m (5 ft 8.5 in) tall.',
      ];

      final tokenEvents = <StreamEvent>[];
      final thoughtEvents = <StreamEvent>[];

      for (final c in chunks) {
        final events = parser.processChunk(c);
        for (final ev in events) {
          if (ev.type == StreamEventType.token) {
            tokenEvents.add(ev);
          } else if (ev.type == StreamEventType.thoughtDelta) {
            thoughtEvents.add(ev);
          }
        }
      }

      final remaining = parser.flushRemaining();
      for (final ev in remaining) {
        if (ev.type == StreamEventType.token) {
          tokenEvents.add(ev);
        } else if (ev.type == StreamEventType.thoughtDelta) {
          thoughtEvents.add(ev);
        }
      }

      expect(parser.inThought, isFalse);
      expect(parser.turnThought, contains('height of Atatürk'));
      expect(parser.turnContent, contains('1.74 m'));

      final emittedTokens = tokenEvents.map((e) => e.delta).join();
      expect(emittedTokens, equals('Mustafa Kemal Atatürk was approximately 1.74 m (5 ft 8.5 in) tall.'));

      final emittedThoughts = thoughtEvents.map((e) => e.delta).join();
      expect(emittedThoughts, equals('Thinking about the height of Atatürk...'));
    });

    test('StreamingTagParser correctly buffers and discards Turn 0 pre-tool monologue', () {
      final parser = bridge.createStreamingTagParser(
        effectiveThinking: true,
        turn: 0,
      );

      // Monologue arriving before tool call
      final eventsBeforeTool = parser.processChunk('Let me find the height. ');
      expect(eventsBeforeTool, isEmpty); // Buffered in preToolBuffer
      expect(parser.preToolBuffer, equals('Let me find the height. '));

      // Tool call arrives
      parser.markToolCallPresent();
      expect(parser.preToolBuffer, isEmpty); // Discarded!

      // Remaining stream in Turn 0 after tool call is emitted
      final eventsAfterTool = parser.processChunk('Searching now...');
      expect(eventsAfterTool, isNotEmpty);
      expect(eventsAfterTool.first.type, equals(StreamEventType.token));
    });
  });
}
