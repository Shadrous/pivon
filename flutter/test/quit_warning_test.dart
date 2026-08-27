import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/ui/features/overlay/widgets/quit_task_warning_dialog.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('Quit Agent Task Warning Tests', () {
    late RustBridgeService bridge;
    late SettingsRepository repository;

    setUp(() {
      bridge = RustBridgeService();
      repository = SettingsRepository(bridge: bridge);
    });

    test('getActiveAgentTasks filters strictly for enabled agent_prompt tasks',
        () async {
      await bridge.scheduleTask(
        taskType: 'system_command',
        scheduleType: 'daily',
        scheduleExpr: '14:00',
        payload: 'shutdown /s /t 0',
        description: 'Test System Shutdown',
      );
      await bridge.scheduleTask(
        taskType: 'agent_prompt',
        scheduleType: 'daily',
        scheduleExpr: '15:00',
        payload: 'Summarize news',
        description: 'Test Agent News',
      );

      final activeAgentTasks = await repository.getActiveAgentTasks();

      // Verify that all returned tasks are enabled and of type agent_prompt
      for (final task in activeAgentTasks) {
        expect(task.taskType, equals('agent_prompt'));
        expect(task.enabled, isTrue);
      }

      // Verify that system_command tasks are NOT included in getActiveAgentTasks
      final allTasks = await repository.listScheduledTasks();
      final systemTasks =
          allTasks.where((t) => t.taskType == 'system_command').toList();
      expect(systemTasks.isNotEmpty, isTrue);

      for (final sysTask in systemTasks) {
        expect(activeAgentTasks.any((t) => t.id == sysTask.id), isFalse);
      }
    });

    final sampleTasks = [
      ScheduledTaskModel(
        id: 'task_agent_1',
        taskType: 'agent_prompt',
        scheduleType: 'daily',
        scheduleExpr: '15:00',
        nextRunAt: 1700000000,
        payload: 'Summarize news and send alert',
        description: 'Daily News Summary',
        enabled: true,
        createdAt: 1690000000,
      ),
      ScheduledTaskModel(
        id: 'task_agent_2',
        taskType: 'agent_prompt',
        scheduleType: 'interval',
        scheduleExpr: '3h',
        nextRunAt: 1700010000,
        payload: 'Check server logs for errors',
        description: '3-Hour Log Check',
        enabled: true,
        createdAt: 1690000000,
      ),
    ];

    testWidgets(
        'QuitTaskWarningDialog renders affected tasks and Keep Running triggers callback',
        (WidgetTester tester) async {
      bool keepRunningCalled = false;
      bool quitConfirmedCalled = false;

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: QuitTaskWarningDialog(
              activeTasks: sampleTasks,
              onKeepRunning: () => keepRunningCalled = true,
              onQuitConfirmed: () => quitConfirmedCalled = true,
            ),
          ),
        ),
      );

      // Verify header and task details
      expect(find.text('Active Agent Tasks Scheduled'), findsOneWidget);
      expect(find.text('Daily News Summary'), findsOneWidget);
      expect(find.text('3-Hour Log Check'), findsOneWidget);
      expect(find.text('DAILY: 15:00'), findsOneWidget);
      expect(find.text('INTERVAL: 3H'), findsOneWidget);

      // Tap "Keep Running in Tray"
      final keepRunningBtn = find.text('Keep Running in Tray');
      expect(keepRunningBtn, findsOneWidget);
      await tester.tap(keepRunningBtn);
      await tester.pump();
      expect(keepRunningCalled, isTrue);
      expect(quitConfirmedCalled, isFalse);
    });

    testWidgets('QuitTaskWarningDialog Halt Tasks & Quit triggers callback',
        (WidgetTester tester) async {
      bool keepRunningCalled = false;
      bool quitConfirmedCalled = false;

      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: QuitTaskWarningDialog(
              activeTasks: sampleTasks,
              onKeepRunning: () => keepRunningCalled = true,
              onQuitConfirmed: () => quitConfirmedCalled = true,
            ),
          ),
        ),
      );

      final quitBtn = find.text('Halt Tasks & Quit');
      expect(quitBtn, findsOneWidget);
      await tester.tap(quitBtn);
      await tester.pump();
      expect(quitConfirmedCalled, isTrue);
      expect(keepRunningCalled, isFalse);
    });
  });
}
