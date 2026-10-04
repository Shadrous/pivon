import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/memory_record_model.dart';
import 'package:piertanova/data/models/storage_stats_model.dart';
import 'package:piertanova/ui/features/settings/widgets/data_privacy_settings.dart';
import 'package:piertanova/ui/features/settings/widgets/full_backup_restore.dart';

void main() {
  test('storage stats reject an absent memory count', () {
    expect(
      () => StorageStatsModel.fromJson({'session_count': 2}),
      throwsA(isA<TypeError>()),
    );
  });

  testWidgets('combined privacy actions expose the restore panel',
      (tester) async {
    _useTallViewport(tester);
    await tester.pumpWidget(_app(FakeDataPrivacyAndBackupActions()));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('full_backup_restore_panel')),
        findsOneWidget);
    expect(find.byKey(const ValueKey('choose_backup_file')), findsOneWidget);
  });

  testWidgets(
      'conversation wipe clears only session memories and refreshes counts',
      (tester) async {
    _useTallViewport(tester);
    final store = FakeDataPrivacyActions();
    await tester.pumpWidget(_app(store));
    await tester.pumpAndSettle();

    expect(find.text('Global'), findsOneWidget);
    expect(find.text(r'Project · C:\workspace\demo'), findsOneWidget);
    expect(find.text('Session · session-1'), findsOneWidget);
    expect(find.text('3 records'), findsOneWidget);
    expect(find.text('1 active'), findsOneWidget);
    expect(find.text('2 stored'), findsOneWidget);

    final wipeButton = find.text('Wipe Chat History');
    await tester.ensureVisible(wipeButton);
    await tester.tap(wipeButton);
    await tester.pumpAndSettle();
    expect(
        find.descendant(
          of: find.byKey(const ValueKey('delete_conversations_dialog')),
          matching: find.textContaining('Global and project memories remain'),
        ),
        findsOneWidget);

    // Cancel first to cover controller cleanup on the dialog's exit animation.
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(wipeButton);
    await tester.tap(wipeButton);
    await tester.pumpAndSettle();
    await tester.enterText(
        find.byKey(const ValueKey('delete_conversations_input')), 'DELETE');
    await tester.pump();
    await tester
        .tap(find.byKey(const ValueKey('delete_conversations_confirm')));
    await tester.pumpAndSettle();

    expect(store.clearCalls, 1);
    expect(store.memoryForgetCalls, 0);
    expect(store.memoryUpdateCalls, 0);
    expect(store.storageReads, 2);
    expect(store.sessionCount, 0);
    expect(store.messageCount, 0);
    expect(store.summaryCount, 0);
    expect(store.memories.map((memory) => memory.id).toSet(),
        {'global-1', 'project-1'});
    expect(store.memories.every((memory) => memory.sourceSessionId == null),
        isTrue);
    expect(find.text('2 records'), findsOneWidget);
    expect(find.text('0 active'), findsOneWidget);
    expect(find.text('0 stored'), findsOneWidget);

    expect(find.text('Session · session-1'), findsNothing);
    expect(find.text('Global'), findsOneWidget);
    expect(find.text(r'Project · C:\workspace\demo'), findsOneWidget);
    expect(find.text('No conversation source'), findsNWidgets(2));
  });

  testWidgets('malformed storage stats display unavailable and can recover',
      (tester) async {
    _useTallViewport(tester);
    final store = FakeDataPrivacyActions()..malformedStats = true;
    await tester.pumpWidget(_app(store));
    await tester.pumpAndSettle();

    expect(find.text('Unavailable'), findsOneWidget);
    expect(
        find.textContaining('Storage counts are unavailable'), findsOneWidget);
    expect(find.text('0 records'), findsNothing);

    store.malformedStats = false;
    await tester.tap(find.text('Retry storage counts'));
    await tester.pumpAndSettle();
    expect(find.text('3 records'), findsOneWidget);
  });
}

Widget _app(DataPrivacyActions actions) => MaterialApp(
      home: Scaffold(body: DataPrivacySettingsView(actions: actions)),
    );

void _useTallViewport(WidgetTester tester) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(1400, 2400);
  addTearDown(tester.view.resetDevicePixelRatio);
  addTearDown(tester.view.resetPhysicalSize);
}

class FakeDataPrivacyActions implements DataPrivacyActions {
  List<MemoryRecordModel> memories = [
    _memory(
      id: 'global-1',
      scope: const MemoryScopeModel.global(),
    ),
    _memory(
      id: 'project-1',
      scope: const MemoryScopeModel.project(r'C:\workspace\demo'),
    ),
    _memory(
      id: 'session-1',
      scope: const MemoryScopeModel.session('session-1'),
    ),
  ];

  int sessionCount = 1;
  int messageCount = 2;
  int summaryCount = 1;
  int clearCalls = 0;
  int memoryForgetCalls = 0;
  int memoryUpdateCalls = 0;
  int storageReads = 0;
  bool malformedStats = false;

  @override
  Future<StorageStatsModel> getStorageStats() async {
    storageReads++;
    if (malformedStats) {
      return StorageStatsModel.fromJson({'session_count': sessionCount});
    }
    return StorageStatsModel(
      sessionCount: sessionCount,
      messageCount: messageCount,
      summaryCount: summaryCount,
      memoryCount:
          memories.where((memory) => memory.state != 'forgotten').length,
      databaseSizeBytes: 4096,
    );
  }

  @override
  Future<void> clearAllSessions() async {
    clearCalls++;
    sessionCount = 0;
    messageCount = 0;
    summaryCount = 0;
    memories = memories
        .where((memory) => memory.scope.kind != 'session')
        .map((memory) => MemoryRecordModel(
              id: memory.id,
              key: memory.key,
              text: memory.text,
              scope: memory.scope,
              sourceSessionId: null,
              sourceMessageId: null,
              provenance: memory.provenance,
              state: memory.state,
              revision: memory.revision,
              createdAt: memory.createdAt,
              updatedAt: memory.updatedAt,
            ))
        .toList();
  }

  @override
  Future<List<MemoryRecordModel>> listMemories() async =>
      memories.where((memory) => memory.state != 'forgotten').toList();

  @override
  Future<MemoryRecordModel> updateMemory({
    required String id,
    required MemoryScopeModel scope,
    required String key,
    required String text,
  }) async {
    memoryUpdateCalls++;
    throw UnsupportedError('memory update is not used by this test');
  }

  @override
  Future<bool> forgetMemory({
    required String id,
    required MemoryScopeModel scope,
  }) async {
    memoryForgetCalls++;
    throw UnsupportedError('memory forgetting is not used by this test');
  }

  @override
  Future<String> exportFullBackupJson() async => 'private-test-backup.json';

  @override
  Future<void> openDataDirectory() async {}

  @override
  Future<int> wipeVectorCache() async => 0;

  @override
  Future<int> resetTrustScores() async => 0;
}

class FakeDataPrivacyAndBackupActions extends FakeDataPrivacyActions
    implements FullBackupRestoreActions {
  @override
  Future<int> validateBackupFile(String filePath) async => 1;

  @override
  Future<int> restoreBackupFile({
    required String filePath,
    required String destructiveConfirmation,
  }) async =>
      2;

  @override
  Future<FullBackupOperationStatusModel> getBackupOperationStatus(
          int operationId) async =>
      throw UnimplementedError();
}

MemoryRecordModel _memory({
  required String id,
  required MemoryScopeModel scope,
}) =>
    MemoryRecordModel(
      id: id,
      key: 'preference-$id',
      text: 'Test memory $id',
      scope: scope,
      sourceSessionId: 'session-1',
      sourceMessageId: 'message-1',
      provenance: 'explicit_user',
      state: 'confirmed',
      revision: 1,
      createdAt: 1789000000,
      updatedAt: 1789000000,
    );
