import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/ui/features/overlay/widgets/quit_task_warning_dialog.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('Quit Agent Task Warning Tests', () {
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
