import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/scheduled_task_run_model.dart';
import 'package:piertanova/data/repositories/scheduled_tasks_repository.dart';
import 'package:piertanova/ui/features/scheduling/widgets/scheduled_tasks_panel.dart';

class _ScheduledTasksRepository implements ScheduledTasksRepository {
  List<ScheduledTaskModel> tasks = [_task()];
  final Map<String, List<ScheduledTaskRunModel>> histories = {};
  int taskLoads = 0;
  int historyLoads = 0;
  int failedTaskLoads = 0;
  int failedHistoryLoads = 0;
  int enableCalls = 0;
  int cancelCalls = 0;
  bool actionAccepted = true;
  Completer<bool>? actionGate;

  @override
  Future<List<ScheduledTaskModel>> listTasks() async {
    taskLoads++;
    if (failedTaskLoads > 0) {
      failedTaskLoads--;
      throw StateError('configured scheduler store unavailable');
    }
    return List<ScheduledTaskModel>.of(tasks);
  }

  @override
  Future<List<ScheduledTaskRunModel>> listRunHistory(String taskId) async {
    historyLoads++;
    if (failedHistoryLoads > 0) {
      failedHistoryLoads--;
      throw StateError('history query failed');
    }
    return List<ScheduledTaskRunModel>.of(histories[taskId] ?? const []);
  }

  @override
  Future<bool> setEnabled(String taskId, bool enabled) async {
    enableCalls++;
    final accepted = await actionGate?.future ?? actionAccepted;
    if (!accepted) return false;
    tasks = tasks
        .map((item) => item.id == taskId
            ? _copyTask(
                item,
                enabled: enabled,
                lastStatus: enabled ? 'enabled' : 'paused',
              )
            : item)
        .toList();
    return true;
  }

  @override
  Future<bool> cancel(String taskId) async {
    cancelCalls++;
    final accepted = await actionGate?.future ?? actionAccepted;
    if (!accepted) return false;
    tasks = tasks
        .map((item) => item.id == taskId
            ? _copyTask(
                item,
                enabled: false,
                lastStatus: 'cancellation-requested',
              )
            : item)
        .toList();
    return true;
  }
}

ScheduledTaskModel _task({
  bool enabled = true,
  String? lastStatus = 'enabled',
  String? lastRunStatus,
  bool needsAttention = false,
  String? lastError,
}) =>
    ScheduledTaskModel(
      id: 'task-local-digest',
      taskType: 'agent_prompt',
      scheduleType: 'daily',
      scheduleExpr: 'TZ=Europe/Istanbul;09:30',
      nextRunAt: 1800000000,
      payload: 'Review local notes',
      description: 'Daily local digest',
      enabled: enabled,
      createdAt: 1700000000,
      lastRunAt: 1799990000,
      lastStatus: lastStatus,
      runCount: 2,
      permissionPolicy: 'bounded_local_reads',
      lastRunStatus: lastRunStatus,
      lastResult: 'Two notes were found.',
      lastError: lastError,
      lastTranscriptRef: 'session:branch-2',
      needsAttention: needsAttention,
    );

ScheduledTaskModel _copyTask(
  ScheduledTaskModel task, {
  required bool enabled,
  required String lastStatus,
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
      lastStatus: lastStatus,
      runCount: task.runCount,
      maxRuns: task.maxRuns,
      permissionPolicy: task.permissionPolicy,
      lastRunStatus: task.lastRunStatus,
      lastResult: task.lastResult,
      lastError: task.lastError,
      lastTranscriptRef: task.lastTranscriptRef,
      needsAttention: task.needsAttention,
    );

ScheduledTaskRunModel _run({
  required String id,
  required int occurrence,
  String status = 'success',
  String? result = 'Run completed',
  String? error,
  bool resultTruncated = false,
}) =>
    ScheduledTaskRunModel(
      runId: id,
      taskId: 'task-local-digest',
      occurrenceAt: occurrence,
      taskRevision: 2,
      ownerId: 'owner-$id',
      attempt: 1,
      claimedAt: occurrence,
      startedAt: occurrence + 1,
      finishedAt: occurrence + 3,
      status: status,
      result: result,
      transcriptRef: null,
      error: error,
      resultTruncated: resultTruncated,
    );

Future<void> _pumpTasks(
  WidgetTester tester,
  _ScheduledTasksRepository repository, {
  double width = 740,
}) async {
  tester.view.physicalSize = Size(width, 900);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(body: ScheduledTasksPanel(repository: repository)),
    ),
  );
  await tester.pump();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets(
      'task history loads from DTOs and makes needs-attention results visible',
      (tester) async {
    final repository = _ScheduledTasksRepository()
      ..tasks = [
        _task(
          lastRunStatus: 'needs-review',
          needsAttention: true,
          lastError: 'Notifier cleanup was not confirmed',
        ),
      ]
      ..histories['task-local-digest'] = [
        _run(id: 'older', occurrence: 1790000000),
        _run(
          id: 'latest',
          occurrence: 1795000000,
          status: 'needs-review',
          result: 'The local summary was saved.',
          error: 'Notifier cleanup was not confirmed',
          resultTruncated: true,
        ),
      ];
    await _pumpTasks(tester, repository);

    expect(find.text('Daily local digest'), findsOneWidget);
    expect(find.textContaining('Needs attention'), findsOneWidget);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();

    expect(repository.historyLoads, 1);
    expect(find.text('Run history'), findsOneWidget);
    expect(find.text('Run completed'), findsOneWidget);
    expect(find.textContaining('Needs attention'), findsNWidgets(2));
    expect(find.textContaining('Notifier cleanup was not confirmed'),
        findsNWidgets(2));
    expect(find.text('Saved result shortened'), findsOneWidget);
    expect(find.textContaining('Europe/Istanbul'), findsOneWidget);
    expect(tester.takeException(), isNull);

    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Notifier cleanup was not confirmed'),
        findsNWidgets(2));
    expect(tester.takeException(), isNull);

    repository.failedHistoryLoads = 1;
    await tester.ensureVisible(find.byTooltip('Refresh history'));
    await tester.tap(find.byTooltip('Refresh history'));
    await tester.pumpAndSettle();
    final retry = find.text('Retry history');
    expect(retry, findsOneWidget);
    await tester.ensureVisible(retry);
    await tester.tap(retry);
    await tester.pumpAndSettle();
    expect(repository.historyLoads, 3);
    expect(find.text('Retry history'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('capped run history states that older records may be omitted',
      (tester) async {
    final repository = _ScheduledTasksRepository()
      ..histories['task-local-digest'] = List<ScheduledTaskRunModel>.generate(
        100,
        (index) => _run(id: 'run-$index', occurrence: 1800000000 + index),
      );
    await _pumpTasks(tester, repository);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();

    expect(find.text('Latest task runs (up to 100).'), findsNothing);
    expect(find.text('Showing the latest 100; older runs may be omitted.'),
        findsOneWidget);
    expect(repository.historyLoads, 1);
    expect(tester.takeException(), isNull);
  });

  testWidgets('pause suppresses repeated clicks and refreshes saved task state',
      (tester) async {
    final repository = _ScheduledTasksRepository()
      ..actionGate = Completer<bool>();
    await _pumpTasks(tester, repository);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();

    final pause = find.text('Pause task');
    await tester.tap(pause);
    await tester.pump();
    expect(repository.enableCalls, 1);
    final disabled = tester.widget<OutlinedButton>(
      find.ancestor(of: pause, matching: find.byType(OutlinedButton)),
    );
    expect(disabled.onPressed, isNull);
    expect(find.text('Submitting task request'), findsNothing);

    repository.actionGate!.complete(true);
    await tester.pumpAndSettle();
    expect(repository.enableCalls, 1);
    expect(repository.taskLoads, 2);
    expect(find.text('Resume task'), findsOneWidget);
    expect(find.text('Pause request saved.'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a cancelled run does not make its recurring task terminal',
      (tester) async {
    final repository = _ScheduledTasksRepository()
      ..tasks = [_task(lastRunStatus: 'cancelled')];
    await _pumpTasks(tester, repository);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();

    final pause = tester.widget<OutlinedButton>(
      find.ancestor(
        of: find.text('Pause task'),
        matching: find.byType(OutlinedButton),
      ),
    );
    final cancel = tester.widget<OutlinedButton>(
      find.ancestor(
        of: find.text('Cancel task'),
        matching: find.byType(OutlinedButton),
      ),
    );
    expect(pause.onPressed, isNotNull);
    expect(cancel.onPressed, isNotNull);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'failed cancellation retries cancellation and reports request truthfully',
      (tester) async {
    final repository = _ScheduledTasksRepository()..actionAccepted = false;
    await _pumpTasks(tester, repository);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel task'));
    await tester.pumpAndSettle();

    expect(repository.cancelCalls, 1);
    expect(repository.enableCalls, 0);
    expect(find.textContaining('Task action failed:'), findsOneWidget);
    expect(find.text('Retry'), findsOneWidget);

    repository.actionAccepted = true;
    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(repository.cancelCalls, 2);
    expect(repository.enableCalls, 0);
    expect(find.textContaining('Cancellation requested.'), findsOneWidget);
    expect(find.text('Resume task'), findsOneWidget);
    final resume = tester.widget<OutlinedButton>(
      find.ancestor(
        of: find.text('Resume task'),
        matching: find.byType(OutlinedButton),
      ),
    );
    expect(resume.onPressed, isNull);
    expect(find.textContaining('cancellation-requested'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('accepted cancel is not repeated when task refresh fails',
      (tester) async {
    final repository = _ScheduledTasksRepository();
    await _pumpTasks(tester, repository);
    repository.failedTaskLoads = 1;
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel task'));
    await tester.pumpAndSettle();

    expect(repository.cancelCalls, 1);
    expect(find.textContaining('Cancellation requested.'), findsOneWidget);
    expect(find.textContaining('Task action failed:'), findsNothing);
    expect(find.text('Task refresh failed'), findsOneWidget);
    expect(find.textContaining('Cancellation requested'), findsNWidgets(3));
    final cancel = tester.widget<OutlinedButton>(
      find.ancestor(
        of: find.text('Cancel task'),
        matching: find.byType(OutlinedButton),
      ),
    );
    expect(cancel.onPressed, isNull);
    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(repository.cancelCalls, 1);
    expect(find.text('Task refresh failed'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'accepted cancellation is replaced by the persisted terminal state',
      (tester) async {
    final repository = _ScheduledTasksRepository();
    await _pumpTasks(tester, repository);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel task'));
    await tester.pumpAndSettle();

    repository.tasks = [
      _copyTask(
        repository.tasks.single,
        enabled: false,
        lastStatus: 'cancelled',
      ),
    ];
    await tester.tap(find.byTooltip('Refresh tasks'));
    await tester.pumpAndSettle();

    expect(find.textContaining('Cancelled · daily'), findsOneWidget);
    expect(find.textContaining('Cancellation requested · daily'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'history failure has a retry action and refresh errors preserve tasks',
      (tester) async {
    final repository = _ScheduledTasksRepository()
      ..failedHistoryLoads = 1
      ..histories['task-local-digest'] = [
        _run(id: 'kept', occurrence: 1795000000),
      ];
    await _pumpTasks(tester, repository);
    await tester.tap(find.text('Daily local digest'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Could not load run history'), findsOneWidget);

    await tester.tap(find.text('Retry history'));
    await tester.pumpAndSettle();
    expect(repository.historyLoads, 2);
    expect(find.text('Run completed'), findsOneWidget);

    repository.failedHistoryLoads = 1;
    await tester.tap(find.byTooltip('Refresh history'));
    await tester.pumpAndSettle();
    expect(repository.historyLoads, 3);
    expect(find.text('Previously loaded history'), findsOneWidget);
    expect(find.text('Run completed'), findsOneWidget);
    await tester.tap(find.text('Retry history'));
    await tester.pumpAndSettle();
    expect(repository.historyLoads, 4);
    expect(find.text('Could not load run history'), findsNothing);

    repository.failedTaskLoads = 1;
    await tester.tap(find.byTooltip('Refresh tasks'));
    await tester.pumpAndSettle();
    expect(find.textContaining('last saved task list'), findsOneWidget);
    expect(find.text('Daily local digest'), findsOneWidget);
    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(repository.taskLoads, 3);
    expect(find.text('Task refresh failed'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('empty state and narrow keyboard layout do not overflow',
      (tester) async {
    final repository = _ScheduledTasksRepository()..tasks = [];
    await _pumpTasks(tester, repository, width: 360);

    expect(find.text('No scheduled tasks yet'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'initial task load failure shows retry instead of a false spinner',
      (tester) async {
    final repository = _ScheduledTasksRepository()..failedTaskLoads = 1;
    await _pumpTasks(tester, repository);
    await tester.pumpAndSettle();

    expect(find.text('Task refresh failed'), findsOneWidget);
    expect(find.text('Loading saved tasks…'), findsNothing);
    expect(find.text('Retry'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
