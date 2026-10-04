import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/ui/features/settings/views/settings_dialog.dart';

class _FakeScheduledTaskActions implements ScheduledTaskActions {
  _FakeScheduledTaskActions(this.tasks);

  List<ScheduledTaskModel> tasks;
  int enableCalls = 0;
  int cancelCalls = 0;
  Completer<bool>? enableCompleter;
  Completer<bool>? cancelCompleter;
  bool enableResult = true;

  @override
  Future<List<ScheduledTaskModel>> listScheduledTasks() async {
    return List<ScheduledTaskModel>.of(tasks);
  }

  @override
  Future<bool> cancelScheduledTask(String taskId) async {
    cancelCalls++;
    final completer = cancelCompleter;
    if (completer != null) await completer.future;
    tasks = tasks
        .map((task) => task.id == taskId
            ? _copyTaskModel(task,
                enabled: false, lastStatus: 'cancel_requested')
            : task)
        .toList();
    return true;
  }

  @override
  Future<bool> setScheduledTaskEnabled(String taskId, bool enabled) async {
    enableCalls++;
    final completer = enableCompleter;
    if (completer != null) await completer.future;
    if (!enableResult) return false;
    tasks = tasks
        .map(
          (task) => task.id == taskId
              ? ScheduledTaskModel(
                  id: task.id,
                  taskType: task.taskType,
                  scheduleType: task.scheduleType,
                  scheduleExpr: task.scheduleExpr,
                  nextRunAt: task.nextRunAt,
                  payload: task.payload,
                  description: task.description,
                  enabled: enabled,
                  createdAt: task.createdAt,
                  lastRunAt: task.lastRunAt,
                  runCount: task.runCount,
                  maxRuns: task.maxRuns,
                  permissionPolicy: task.permissionPolicy,
                  lastRunStatus: task.lastRunStatus,
                  lastResult: task.lastResult,
                  lastError: task.lastError,
                  lastTranscriptRef: task.lastTranscriptRef,
                  needsAttention: task.needsAttention,
                  lastStatus: enabled ? 'enabled' : 'paused',
                )
              : task,
        )
        .toList();
    return true;
  }
}

ScheduledTaskModel _copyTaskModel(
  ScheduledTaskModel task, {
  required bool enabled,
  String? lastStatus,
}) =>
    ScheduledTaskModel(
      id: task.id,
      taskType: task.taskType,
      scheduleType: task.scheduleType,
      scheduleExpr: task.scheduleExpr,
      nextRunAt: task.nextRunAt,
      payload: task.payload,
      description: task.description,
      enabled: enabled,
      createdAt: task.createdAt,
      lastRunAt: task.lastRunAt,
      lastStatus: lastStatus ?? task.lastStatus,
      runCount: task.runCount,
      maxRuns: task.maxRuns,
      permissionPolicy: task.permissionPolicy,
      lastRunStatus: task.lastRunStatus,
      lastResult: task.lastResult,
      lastError: task.lastError,
      lastTranscriptRef: task.lastTranscriptRef,
      needsAttention: task.needsAttention,
    );

ScheduledTaskModel _task({
  bool enabled = true,
  String? lastStatus = 'submitted',
  String? lastRunStatus = 'submitted',
  String? lastError,
  bool needsAttention = false,
}) =>
    ScheduledTaskModel(
      id: 'task-1',
      taskType: 'reminder',
      scheduleType: 'daily',
      scheduleExpr: 'TZ=Europe/Istanbul;09:30',
      nextRunAt: 1800000000,
      payload: 'Send reminder',
      description: 'Daily reminder',
      enabled: enabled,
      createdAt: 1700000000,
      lastStatus: lastStatus,
      lastRunStatus: lastRunStatus,
      lastError: lastError,
      needsAttention: needsAttention,
      lastResult: 'Reminder submitted to the notifier process',
    );

Future<void> _pumpTask(
  WidgetTester tester,
  _FakeScheduledTaskActions actions,
) async {
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SizedBox(
          width: 700,
          child: _ScheduledTaskHarness(actions: actions),
        ),
      ),
    ),
  );
  await tester.pump();
}

class _ScheduledTaskHarness extends StatefulWidget {
  const _ScheduledTaskHarness({required this.actions});

  final _FakeScheduledTaskActions actions;

  @override
  State<_ScheduledTaskHarness> createState() => _ScheduledTaskHarnessState();
}

class _ScheduledTaskHarnessState extends State<_ScheduledTaskHarness> {
  late ScheduledTaskModel _task = widget.actions.tasks.single;

  Future<void> _refresh() async {
    final tasks = await widget.actions.listScheduledTasks();
    if (mounted && tasks.isNotEmpty) {
      setState(() => _task = tasks.single);
    }
  }

  @override
  Widget build(BuildContext context) => ScheduledTaskItem(
        task: _task,
        taskActions: widget.actions,
        onRefresh: _refresh,
      );
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('task controls dispatch once and refresh durable DTO state',
      (tester) async {
    tester.view.physicalSize = const Size(1200, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final actions = _FakeScheduledTaskActions([_task()])
      ..enableCompleter = Completer<bool>();
    await _pumpTask(tester, actions);

    expect(find.text('Saved timezone: Europe/Istanbul'), findsOneWidget);
    expect(find.textContaining('Next run:'), findsOneWidget);
    expect(find.text('Last run: submitted'), findsOneWidget);

    await tester.tap(find.byTooltip('Pause Task'));
    await tester.pump();
    expect(actions.enableCalls, 1);
    expect(find.byTooltip('Submitting task request'), findsOneWidget);
    expect(find.byTooltip('Pause Task'), findsNothing);

    actions.enableCompleter!.complete(true);
    await tester.pumpAndSettle();

    expect(actions.enableCalls, 1);
    expect(find.byTooltip('Resume Task'), findsOneWidget);

    await tester.tap(find.byTooltip('Resume Task'));
    await tester.pumpAndSettle();
    expect(actions.enableCalls, 2);
    expect(find.byTooltip('Pause Task'), findsOneWidget);

    await tester.tap(find.byTooltip('Cancel Task'));
    await tester.pumpAndSettle();
    expect(actions.cancelCalls, 1);
    expect(find.text('Daily reminder'), findsOneWidget);
    expect(find.textContaining('Cancellation requested'), findsOneWidget);
    expect(find.byTooltip('Cancel Task'), findsNothing);

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: SizedBox(
            width: 700,
            child: ScheduledTaskItem(
              task: _task(
                enabled: false,
                lastStatus: 'cancelled',
                lastRunStatus: 'cancelled',
              ),
              taskActions: actions,
              onRefresh: () async {},
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    expect(find.text('Last run: cancelled'), findsOneWidget);
    expect(find.textContaining('Cancellation requested'), findsNothing);
    expect(find.byTooltip('Resume Task'), findsOneWidget);
  });

  testWidgets('cancel shows pending request and prevents repeat clicks',
      (tester) async {
    tester.view.physicalSize = const Size(1200, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final actions = _FakeScheduledTaskActions([_task()])
      ..cancelCompleter = Completer<bool>();
    await _pumpTask(tester, actions);

    await tester.tap(find.byTooltip('Cancel Task'));
    await tester.pump();
    expect(actions.cancelCalls, 1);
    expect(find.byTooltip('Submitting task request'), findsOneWidget);
    expect(find.textContaining('Cancellation requested'), findsNothing);

    actions.cancelCompleter!.complete(true);
    await tester.pumpAndSettle();
    expect(actions.cancelCalls, 1);
    expect(find.textContaining('Cancellation requested'), findsOneWidget);
    expect(find.byTooltip('Cancel Task'), findsNothing);
  });

  testWidgets('task action failure is visible and retry calls Rust again',
      (tester) async {
    tester.view.physicalSize = const Size(1200, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final actions = _FakeScheduledTaskActions([_task()])..enableResult = false;
    await _pumpTask(tester, actions);

    await tester.tap(find.byTooltip('Pause Task'));
    await tester.pumpAndSettle();
    expect(actions.enableCalls, 1);
    expect(find.textContaining('Task action failed:'), findsOneWidget);
    expect(find.text('Retry'), findsOneWidget);

    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(actions.enableCalls, 2);
  });

  testWidgets('uncertain run state and reason come from the task DTO',
      (tester) async {
    tester.view.physicalSize = const Size(1200, 1000);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final actions = _FakeScheduledTaskActions([
      _task(
        lastStatus: 'needs-review',
        lastRunStatus: 'needs-review',
        lastError: 'Notifier cleanup uncertain',
        needsAttention: true,
      ),
    ]);
    await _pumpTask(tester, actions);

    expect(find.text('Last run: needs-review'), findsOneWidget);
    expect(find.textContaining('Needs attention: Notifier cleanup uncertain'),
        findsOneWidget);
  });
}
