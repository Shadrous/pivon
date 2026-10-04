import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/memory_candidate_attempt_model.dart';
import 'package:piertanova/data/models/memory_record_model.dart';
import 'package:piertanova/data/models/storage_stats_model.dart';
import 'package:piertanova/ui/features/settings/widgets/memory_management.dart';

void main() {
  testWidgets('memory inspection shows scope, provenance and source',
      (tester) async {
    final actions = FakeMemoryActions([_memory()]);
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    expect(find.text('reply_style'), findsOneWidget);
    expect(find.text('Project · C:/workspace/demo'), findsOneWidget);
    expect(find.text('Added by you'), findsOneWidget);
    expect(find.text('Source · session session-1 / message message-1'),
        findsOneWidget);
    expect(find.text('Keep the first answer brief.'), findsOneWidget);
  });

  testWidgets('edit persists through the memory action boundary',
      (tester) async {
    final actions = FakeMemoryActions([_memory()]);
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('memory_edit_memory-1')));
    await tester.pumpAndSettle();
    await tester.enterText(
        find.byKey(const ValueKey('memory_edit_text')), 'Use a fuller answer.');
    await tester.tap(find.byKey(const ValueKey('memory_edit_save')));
    await tester.pumpAndSettle();

    expect(actions.lastUpdateScope, _memory().scope);
    expect(actions.records.single.text, 'Use a fuller answer.');
    expect(find.text('Memory updated.'), findsOneWidget);
  });

  testWidgets('forget requires exact confirmation and leaves chat history',
      (tester) async {
    final actions = FakeMemoryActions([_memory()]);
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('memory_forget_memory-1')));
    await tester.pumpAndSettle();
    expect(find.textContaining('conversation history remains'), findsOneWidget);
    final confirm = tester.widget<ElevatedButton>(
        find.byKey(const ValueKey('memory_forget_confirm')));
    expect(confirm.onPressed, isNull);

    await tester.enterText(
        find.byKey(const ValueKey('memory_forget_input')), 'FORGET');
    await tester.pump();
    final enabledConfirm = tester.widget<ElevatedButton>(
        find.byKey(const ValueKey('memory_forget_confirm')));
    expect(enabledConfirm.onPressed, isNotNull);
    await tester.tap(find.byKey(const ValueKey('memory_forget_confirm')));
    await tester.pumpAndSettle();

    expect(actions.forgetCalls, 1);
    expect(actions.lastForgetScope, _memory().scope);
    expect(find.text('No saved memories.'), findsOneWidget);
    expect(find.text('Memory forgotten.'), findsOneWidget);
  });

  testWidgets('load errors remain visible and retry recovers', (tester) async {
    final actions = FakeMemoryActions([_memory()])..failNextList = true;
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    expect(
        find.textContaining('Could not load saved memories'), findsOneWidget);
    await tester.tap(find.text('Retry'));
    await tester.pumpAndSettle();
    expect(find.text('reply_style'), findsOneWidget);
  });

  testWidgets(
      'malformed extraction failure is visible without confirmed memory',
      (tester) async {
    final actions = FakeMemoryActions([])..attempts = [_failedAttempt()];
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    expect(
      find.text(
          'Memory suggestion extraction failed. No memory was confirmed. Source message message-2.'),
      findsOneWidget,
    );
    expect(find.text('No saved memories.'), findsOneWidget);
    expect(find.text('No memory suggestions need review.'), findsOneWidget);
  });

  testWidgets('conversation suggestions require an explicit review action',
      (tester) async {
    final candidate = _candidate();
    final actions = FakeMemoryActions([])..candidates = [candidate];
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    expect(find.text('I prefer concise answers.'), findsOneWidget);
    expect(find.byKey(const ValueKey('memory_candidate_accept_candidate-1')),
        findsOneWidget);
    expect(actions.acceptCalls, 0);
    expect(actions.conversationMemoryLearningEnabled, isFalse);

    await tester.tap(
        find.byKey(const ValueKey('memory_candidate_correct_candidate-1')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('memory_edit_text')),
        'Keep replies concise.');
    await tester.tap(find.byKey(const ValueKey('memory_edit_save')));
    await tester.pumpAndSettle();

    expect(actions.acceptCalls, 1);
    expect(actions.lastCorrectedKey, 'response_style');
    expect(actions.lastCorrectedText, 'Keep replies concise.');
    expect(find.text('Memory suggestion confirmed.'), findsOneWidget);
    expect(find.text('No memory suggestions need review.'), findsOneWidget);
  });

  testWidgets('learning toggle persists opt-in setting through actions',
      (tester) async {
    final actions = FakeMemoryActions([]);
    await tester.pumpWidget(_app(actions));
    await tester.pumpAndSettle();

    await tester
        .tap(find.byKey(const ValueKey('conversation_memory_learning_toggle')));
    await tester.pumpAndSettle();

    expect(actions.conversationMemoryLearningEnabled, isTrue);
    expect(
        find.text('Conversation memory suggestions enabled.'), findsOneWidget);
  });

  test('memory scope JSON round trips the Rust tagged representation', () {
    const project = MemoryScopeModel.project('C:/workspace/demo');
    expect(project.toJson(), {
      'kind': 'project',
      'project_root': 'C:/workspace/demo',
    });
    expect(MemoryScopeModel.fromJson(project.toJson()), project);
  });

  test('memory DTO round trips provenance and conversation lineage', () {
    final original = _memory();
    final decoded = MemoryRecordModel.fromJson(original.toJson());

    expect(decoded.id, original.id);
    expect(decoded.key, original.key);
    expect(decoded.text, original.text);
    expect(decoded.scope, original.scope);
    expect(decoded.sourceSessionId, original.sourceSessionId);
    expect(decoded.sourceMessageId, original.sourceMessageId);
    expect(decoded.provenance, original.provenance);
    expect(decoded.state, original.state);
    expect(decoded.revision, original.revision);
  });

  test(
      'candidate attempt status decodes malformed extraction as visible failure',
      () {
    final status = MemoryCandidateAttemptStatusModel.fromJson({
      'source_session_id': 'session-1',
      'source_message_id': 'message-2',
      'state': 'failed',
      'candidate_count': 0,
      'updated_at': 1789000001,
    });

    expect(status.state, MemoryCandidateAttemptState.failed);
    expect(status.label, contains('No memory was confirmed'));
  });

  test('storage telemetry keeps the explicit memory count', () {
    final stats = StorageStatsModel.fromJson({'memory_count': 4});
    expect(stats.memoryCount, 4);
    expect(stats.toJson()['memory_count'], 4);
  });
}

Widget _app(MemoryManagementActions actions) => MaterialApp(
      home: Scaffold(
        body: SingleChildScrollView(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: MemoryManagementView(actions: actions),
          ),
        ),
      ),
    );

MemoryRecordModel _memory() => const MemoryRecordModel(
      id: 'memory-1',
      key: 'reply_style',
      text: 'Keep the first answer brief.',
      scope: MemoryScopeModel.project('C:/workspace/demo'),
      sourceSessionId: 'session-1',
      sourceMessageId: 'message-1',
      provenance: 'explicit_user',
      state: 'confirmed',
      revision: 1,
      createdAt: 1789000000,
      updatedAt: 1789000000,
    );

MemoryRecordModel _candidate() => const MemoryRecordModel(
      id: 'candidate-1',
      key: 'response_style',
      text: 'I prefer concise answers.',
      scope: MemoryScopeModel.global(),
      sourceSessionId: 'session-1',
      sourceMessageId: 'message-1',
      provenance: 'conversation',
      state: 'candidate',
      revision: 1,
      createdAt: 1789000000,
      updatedAt: 1789000000,
    );

MemoryCandidateAttemptStatusModel _failedAttempt() =>
    const MemoryCandidateAttemptStatusModel(
      sourceSessionId: 'session-1',
      sourceMessageId: 'message-2',
      state: MemoryCandidateAttemptState.failed,
      candidateCount: 0,
      updatedAt: 1789000001,
    );

class FakeMemoryActions
    implements MemoryManagementActions, ConversationMemoryCandidateActions {
  FakeMemoryActions(this.records);

  List<MemoryRecordModel> records;
  List<MemoryRecordModel> candidates = [];
  List<MemoryCandidateAttemptStatusModel> attempts = [];
  @override
  bool conversationMemoryLearningEnabled = false;
  bool failNextList = false;
  int forgetCalls = 0;
  int acceptCalls = 0;
  String? lastCorrectedKey;
  String? lastCorrectedText;
  MemoryScopeModel? lastUpdateScope;
  MemoryScopeModel? lastForgetScope;

  @override
  Future<List<MemoryRecordModel>> listMemories() async {
    if (failNextList) {
      failNextList = false;
      throw StateError('private test failure');
    }
    return records.where((memory) => memory.state != 'forgotten').toList();
  }

  @override
  Future<List<MemoryRecordModel>> listMemoryCandidates() async => candidates;

  @override
  Future<MemoryRecordModel> acceptMemoryCandidate({
    required String id,
    required MemoryScopeModel scope,
    String? correctedKey,
    String? correctedText,
    String? supersedesMemoryId,
  }) async {
    acceptCalls++;
    lastCorrectedKey = correctedKey;
    lastCorrectedText = correctedText;
    final index = candidates.indexWhere((memory) => memory.id == id);
    final old = candidates.removeAt(index);
    final confirmed = MemoryRecordModel(
      id: old.id,
      key: correctedKey ?? old.key,
      text: correctedText ?? old.text,
      scope: scope,
      sourceSessionId: old.sourceSessionId,
      sourceMessageId: old.sourceMessageId,
      provenance: old.provenance,
      state: 'confirmed',
      revision: old.revision + 1,
      createdAt: old.createdAt,
      updatedAt: old.updatedAt + 1,
    );
    records.add(confirmed);
    return confirmed;
  }

  @override
  Future<bool> rejectMemoryCandidate({required String id}) async {
    candidates.removeWhere((memory) => memory.id == id);
    return true;
  }

  @override
  Future<List<MemoryCandidateAttemptStatusModel>>
      listRecentMemoryCandidateAttempts() async => attempts;

  @override
  Future<void> setConversationMemoryLearningEnabled(bool enabled) async {
    conversationMemoryLearningEnabled = enabled;
  }

  @override
  Future<MemoryRecordModel> updateMemory({
    required String id,
    required MemoryScopeModel scope,
    required String key,
    required String text,
  }) async {
    lastUpdateScope = scope;
    final index = records.indexWhere((memory) => memory.id == id);
    final old = records[index];
    records[index] = MemoryRecordModel(
      id: old.id,
      key: key,
      text: text,
      scope: scope,
      sourceSessionId: old.sourceSessionId,
      sourceMessageId: old.sourceMessageId,
      provenance: old.provenance,
      state: old.state,
      revision: old.revision + 1,
      createdAt: old.createdAt,
      updatedAt: old.updatedAt + 1,
    );
    return records[index];
  }

  @override
  Future<bool> forgetMemory({
    required String id,
    required MemoryScopeModel scope,
  }) async {
    forgetCalls++;
    lastForgetScope = scope;
    records = records
        .map((memory) => memory.id == id
            ? MemoryRecordModel(
                id: memory.id,
                key: null,
                text: null,
                scope: memory.scope,
                sourceSessionId: memory.sourceSessionId,
                sourceMessageId: memory.sourceMessageId,
                provenance: memory.provenance,
                state: 'forgotten',
                revision: memory.revision + 1,
                createdAt: memory.createdAt,
                updatedAt: memory.updatedAt + 1,
              )
            : memory)
        .toList();
    return true;
  }
}
