import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/ui/features/settings/widgets/full_backup_restore.dart';

class _FakeBackupActions implements FullBackupRestoreActions {
  int _nextId = 1;
  int validationCalls = 0;
  int restoreCalls = 0;
  final confirmations = <String>[];
  final _statuses = <int, List<FullBackupOperationStatusModel>>{};

  @override
  Future<int> validateBackupFile(String filePath) async {
    validationCalls++;
    final id = _nextId++;
    _statuses[id] = [
      _status(
        id,
        kind: 'validate',
        phase: 'validating',
        message: 'Checking the selected backup',
      ),
      _status(
        id,
        kind: 'validate',
        phase: 'completed',
        message: 'Backup operation completed',
        resultJson: jsonEncode(_validationReport),
      ),
    ];
    return id;
  }

  @override
  Future<int> restoreBackupFile({
    required String filePath,
    required String destructiveConfirmation,
  }) async {
    restoreCalls++;
    confirmations.add(destructiveConfirmation);
    final id = _nextId++;
    _statuses[id] = restoreCalls == 1
        ? [
            _status(
              id,
              kind: 'restore',
              phase: 'failed',
              message: 'Backup operation failed',
              errorMessage: 'The runtime is busy; try again.',
            ),
          ]
        : [
            _status(
              id,
              kind: 'restore',
              phase: 'publishing',
              message: 'Publishing the restored database',
            ),
            _status(
              id,
              kind: 'restore',
              phase: 'completed',
              message: 'Backup operation completed',
              resultJson: jsonEncode(_restoreReport),
            ),
          ];
    return id;
  }

  @override
  Future<FullBackupOperationStatusModel> getBackupOperationStatus(
      int operationId) async {
    final statuses = _statuses[operationId]!;
    if (statuses.length > 1) return statuses.removeAt(0);
    return statuses.single;
  }

  FullBackupOperationStatusModel _status(
    int id, {
    required String kind,
    required String phase,
    required String message,
    String? resultJson,
    String? errorMessage,
  }) =>
      FullBackupOperationStatusModel(
        operationId: id,
        kind: kind,
        phase: phase,
        message: message,
        resultJson: resultJson,
        errorMessage: errorMessage,
      );
}

const _validationReport = <String, Object>{
  'source_version': '0.6.0',
  'session_count': 2,
  'message_count': 7,
  'summary_count': 1,
  'trust_domain_count': 3,
  'scheduled_task_count': 2,
  'scheduled_task_run_count': 4,
  'explicit_memory_count': 5,
  'explicit_memory_revision_count': 1,
};

const _restoreReport = <String, Object>{
  ..._validationReport,
  'migrated_from_legacy': false,
  'disabled_task_count': 2,
  'vector_cache_included': false,
};

Future<void> _pumpUntilVisible(WidgetTester tester, Finder finder) async {
  for (var attempt = 0; attempt < 30; attempt++) {
    await tester.pump(const Duration(milliseconds: 150));
    if (finder.evaluate().isNotEmpty) return;
  }
  fail('Timed out waiting for $finder');
}

void main() {
  testWidgets(
      'selecting a backup shows the validated version and record counts',
      (tester) async {
    final actions = _FakeBackupActions();
    final pickedPath = Completer<String?>();
    var pickerCalls = 0;
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(
          child: FullBackupRestorePanel(
            actions: actions,
            pickBackupFile: () {
              pickerCalls++;
              return pickedPath.future;
            },
          ),
        ),
      ),
    ));

    await tester.tap(find.byKey(const ValueKey('choose_backup_file')));
    await tester.pump();
    expect(pickerCalls, 1);
    expect(
      tester
          .widget<OutlinedButton>(
              find.byKey(const ValueKey('choose_backup_file')))
          .onPressed,
      isNull,
    );
    pickedPath.complete(r'C:\private\backup.json');
    await _pumpUntilVisible(tester, find.text('Validated 0.6.0 backup'));

    expect(actions.validationCalls, 1);
    expect(find.text('backup.json'), findsOneWidget);
    expect(find.text('2 sessions · 7 messages · 1 summaries'), findsOneWidget);
    expect(
        find.byKey(const ValueKey('restore_selected_backup')), findsOneWidget);
    expect(find.byType(LinearProgressIndicator), findsNothing);
  });

  testWidgets(
      'restore requires exact confirmation and retry retains the selection',
      (tester) async {
    final actions = _FakeBackupActions();
    var refreshed = 0;
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(
          child: FullBackupRestorePanel(
            actions: actions,
            pickBackupFile: () async => r'C:\private\backup.json',
            onRestored: () => refreshed++,
          ),
        ),
      ),
    ));

    await tester.tap(find.byKey(const ValueKey('choose_backup_file')));
    await _pumpUntilVisible(tester, find.text('Validated 0.6.0 backup'));
    await tester.tap(find.byKey(const ValueKey('restore_selected_backup')));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<ElevatedButton>(
              find.byKey(const ValueKey('restore_selected_backup')))
          .onPressed,
      isNull,
    );
    await tester.tap(find.byKey(const ValueKey('cancel_restore_backup')));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<ElevatedButton>(
              find.byKey(const ValueKey('restore_selected_backup')))
          .onPressed,
      isNotNull,
    );
    await tester.tap(find.byKey(const ValueKey('restore_selected_backup')));
    await tester.pumpAndSettle();

    final confirm = find.byKey(const ValueKey('confirm_restore_backup'));
    expect(tester.widget<ElevatedButton>(confirm).onPressed, isNull);
    await tester.enterText(
      find.byKey(const ValueKey('restore_backup_confirmation_input')),
      'DELETE ',
    );
    await tester.pump();
    expect(tester.widget<ElevatedButton>(confirm).onPressed, isNull);
    await tester.enterText(
      find.byKey(const ValueKey('restore_backup_confirmation_input')),
      'DELETE',
    );
    await tester.pump();
    expect(tester.widget<ElevatedButton>(confirm).onPressed, isNotNull);
    await tester.tap(confirm);
    await tester.pump();
    await _pumpUntilVisible(
        tester, find.byKey(const ValueKey('retry_backup_restore')));

    expect(actions.restoreCalls, 1);
    expect(actions.confirmations, ['DELETE']);
    expect(find.text('The runtime is busy; try again.'), findsOneWidget);
    expect(find.text('backup.json'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('retry_backup_restore')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const ValueKey('restore_backup_confirmation_input')),
      'DELETE',
    );
    await tester.pump();
    await tester.tap(confirm);
    await tester.pump();
    await _pumpUntilVisible(tester, find.text('Restore completed'));

    expect(actions.restoreCalls, 2);
    expect(actions.confirmations, ['DELETE', 'DELETE']);
    expect(refreshed, 1);
    expect(find.text('2 imported tasks disabled for safety'), findsOneWidget);
    expect(find.byKey(const ValueKey('restore_committed_refresh_warning')),
        findsNothing);
  });

  testWidgets('committed refresh failure warns against replaying the import',
      (tester) async {
    final actions = _FakeBackupActions();
    var pickerCalls = 0;
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(
          child: FullBackupRestorePanel(
            actions: _CommittedRefreshFailureActions(actions),
            pickBackupFile: () async {
              pickerCalls++;
              return r'C:\private\backup.json';
            },
          ),
        ),
      ),
    ));

    await tester.tap(find.byKey(const ValueKey('choose_backup_file')));
    await _pumpUntilVisible(tester, find.text('Validated 0.6.0 backup'));
    await tester.tap(find.byKey(const ValueKey('restore_selected_backup')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const ValueKey('restore_backup_confirmation_input')),
      'DELETE',
    );
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('confirm_restore_backup')));
    await tester.pump();
    await _pumpUntilVisible(tester,
        find.byKey(const ValueKey('restore_committed_refresh_warning')));

    expect(find.byKey(const ValueKey('retry_backup_restore')), findsNothing);
    expect(find.byKey(const ValueKey('restore_selected_backup')), findsNothing);
    expect(
      tester
          .widget<OutlinedButton>(
              find.byKey(const ValueKey('choose_backup_file')))
          .onPressed,
      isNull,
    );
    expect(pickerCalls, 1);
    expect(find.textContaining('Do not repeat the import'), findsOneWidget);
  });
}

class _CommittedRefreshFailureActions implements FullBackupRestoreActions {
  final _FakeBackupActions base;

  const _CommittedRefreshFailureActions(this.base);

  @override
  Future<int> validateBackupFile(String filePath) =>
      base.validateBackupFile(filePath);

  @override
  Future<int> restoreBackupFile({
    required String filePath,
    required String destructiveConfirmation,
  }) async {
    final id = await base.restoreBackupFile(
      filePath: filePath,
      destructiveConfirmation: destructiveConfirmation,
    );
    base._statuses[id] = [
      base._status(
        id,
        kind: 'restore',
        phase: 'committed_needs_refresh',
        message: 'Restore committed; runtime refresh needs retry',
        errorMessage: 'Injected refresh failure',
      ),
    ];
    return id;
  }

  @override
  Future<FullBackupOperationStatusModel> getBackupOperationStatus(
          int operationId) =>
      base.getBackupOperationStatus(operationId);
}
