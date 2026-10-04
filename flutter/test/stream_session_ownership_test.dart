import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/models/source_evidence_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/models/stream_event.dart';
import 'package:piertanova/data/repositories/chat_repository.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/repositories/skills_repository.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/main.dart';
import 'package:piertanova/ui/core/widgets/thought_process_button.dart';

Finder _textFieldWithLabel(String label) => find.byWidgetPredicate(
      (widget) => widget is TextField && widget.decoration?.labelText == label,
    );

class _ControlledChatRepository extends ChatRepository {
  final SessionRecord sessionA = const SessionRecord(
    id: 'session-a',
    title: 'Session A',
    createdAt: 1,
    updatedAt: 1,
  );
  final SessionRecord sessionB = const SessionRecord(
    id: 'session-b',
    title: 'Session B',
    createdAt: 2,
    updatedAt: 2,
  );
  final Map<String, StreamController<StreamEvent>> streams = {};
  final Map<String, List<MessageRecord>> persisted = {};
  final List<SessionRecord> sessions = [];
  final List<String> switchCalls = [];
  final List<String> approvalCalls = [];
  final List<String> renameCalls = [];
  final List<String> deleteCalls = [];
  final List<String> branchCalls = [];
  String? activeSessionId = 'session-a';
  int createCalls = 0;
  Completer<List<MessageRecord>>? nextHistory;
  Completer<void>? nextApprovalResolution;
  Object? nextApprovalError;

  _ControlledChatRepository() {
    sessions.addAll([sessionA, sessionB]);
    persisted['session-a'] = [];
    persisted['session-b'] = [];
  }

  @override
  Future<List<SessionRecord>> listSessions() async => List.from(sessions);

  @override
  Future<SessionRecord> createSession([String? title]) async {
    createCalls++;
    return sessionA;
  }

  @override
  Future<SessionRecord> renameSession(String sessionId, String title) async {
    renameCalls.add('$sessionId:$title');
    final index = sessions.indexWhere((session) => session.id == sessionId);
    if (index < 0) throw StateError('Session $sessionId not found');
    final old = sessions[index];
    final renamed = SessionRecord(
      id: old.id,
      parentSessionId: old.parentSessionId,
      title: title,
      createdAt: old.createdAt,
      updatedAt: old.updatedAt + 1,
    );
    sessions[index] = renamed;
    return renamed;
  }

  @override
  Future<SessionDeleteResult> deleteSession(
    String sessionId,
    String confirmation,
  ) async {
    deleteCalls.add('$sessionId:$confirmation');
    if (confirmation != 'DELETE') throw StateError('exact DELETE required');
    final removed = sessions.where((session) => session.id == sessionId);
    if (removed.isEmpty) throw StateError('Session $sessionId not found');
    final messageCount = persisted[sessionId]?.length ?? 0;
    sessions.removeWhere((session) => session.id == sessionId);
    persisted.remove(sessionId);
    if (activeSessionId == sessionId) {
      activeSessionId = sessions.isEmpty ? null : sessions.first.id;
    }
    return SessionDeleteResult(
      deletedSessionId: sessionId,
      replacementActiveSessionId: activeSessionId,
      deletedSessionCount: 1,
      deletedMessageCount: messageCount,
      deletedSummaryCount: 0,
      deletedMemoryCount: 0,
    );
  }

  @override
  Stream<StreamEvent> streamChat(
    String prompt, {
    String? sessionId,
    bool? enableThinking,
    int? thinkingLevel,
    bool? enableInternet,
  }) {
    final controller = StreamController<StreamEvent>();
    streams[sessionId!] = controller;
    return controller.stream;
  }

  @override
  Future<void> switchSession(String sessionId) async {
    switchCalls.add(sessionId);
    activeSessionId = sessionId;
  }

  @override
  Future<SessionRecord> branchSession(String messageId, [String? title]) async {
    branchCalls.add(messageId);
    final sourceId = activeSessionId!;
    final sourceMessages = persisted[sourceId] ?? const <MessageRecord>[];
    final messageIndex =
        sourceMessages.indexWhere((message) => message.id == messageId);
    if (messageIndex < 0) throw StateError('Message $messageId not found');
    final branch = SessionRecord(
      id: 'branch-${branchCalls.length}',
      parentSessionId: sourceId,
      title: title ?? 'Branch from $sourceId',
      createdAt: 3,
      updatedAt: 3,
    );
    sessions.insert(0, branch);
    persisted[branch.id] = sourceMessages
        .take(messageIndex + 1)
        .map((message) => MessageRecord(
              id: '${message.id}-copy',
              sessionId: branch.id,
              parentMessageId: message.parentMessageId,
              role: message.role,
              content: message.content,
              name: message.name,
              toolCallId: message.toolCallId,
              toolCallsJson: message.toolCallsJson,
              tokenCount: message.tokenCount,
              createdAt: message.createdAt,
            ))
        .toList();
    activeSessionId = branch.id;
    return branch;
  }

  @override
  Future<void> approveTool(String requestId, bool approved) {
    approvalCalls.add('$requestId:$approved');
    final error = nextApprovalError;
    nextApprovalError = null;
    if (error != null) return Future<void>.error(error);
    final pending = nextApprovalResolution;
    nextApprovalResolution = null;
    return pending?.future ?? Future<void>.value();
  }

  @override
  Future<List<MessageRecord>> getSessionMessages(String sessionId) async {
    final pending = nextHistory;
    nextHistory = null;
    if (pending != null) return pending.future;
    return List<MessageRecord>.from(persisted[sessionId] ?? const []);
  }

  @override
  Future<ContextStats> getContextStats() async => ContextStats(
        sessionId: activeSessionId ?? '',
        sessionTitle: activeSessionId == null
            ? 'No active session'
            : sessions
                .firstWhere(
                  (session) => session.id == activeSessionId,
                  orElse: () => sessionA,
                )
                .title,
        isSummarizing: false,
        totalContext: 8192,
        generationReserve: 256,
        totalBranchMessages: 0,
        assembledTokens: 0,
        injectedMemoryChunks: 0,
        summaryCount: 0,
      );
}

class _FakeSettingsRepository extends SettingsRepository {
  @override
  PiertanovaConfig getConfig() => const PiertanovaConfig();

  @override
  Future<HardwareProfile> getHardwareProfile() async => const HardwareProfile(
        gpuName: 'fixture',
        vramTotalMb: 4096,
        modelWeightMb: 1000,
        safeContextSteps: [4096, 8192],
        safeLimit: 8192,
        defaultContext: 4096,
      );

  @override
  Future<SystemStatus> getSystemStatus() async => const SystemStatus(
        isModelLoaded: false,
        activeStreamsCount: 0,
        vramAllocatedMb: null,
        contextTokensUsed: 0,
        isSummarizing: false,
        safeLimitTokens: 8192,
      );
}

class _FakeSkillsRepository extends SkillsRepository {
  @override
  Future<List<SkillManifest>> scanSkills() async => const [];
}

MessageRecord _message(
        String id, String sessionId, String role, String content) =>
    MessageRecord(
      id: id,
      sessionId: sessionId,
      role: role,
      content: content,
      tokenCount: 1,
      createdAt: 1,
    );

void main() {
  testWidgets(
      'keeps A stream callbacks isolated while B is displayed and restores durable A',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final chat = _ControlledChatRepository();
    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.docked,
          chatRepository: chat,
          settingsRepository: _FakeSettingsRepository(),
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final prompt = find.byType(TextField);
    await tester.enterText(prompt, 'prompt A');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(chat.streams.containsKey('session-a'), isTrue);

    await tester.tap(find.text('Session B').last);
    await tester.pump();
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.thoughtDelta,
      delta: 'A thought',
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolStarted,
      toolName: 'fixture_tool',
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.token,
      delta: 'A prefix',
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolFinished,
      toolName: 'fixture_tool',
      output: 'tool output',
      success: true,
    ));
    await tester.pump();
    expect(find.textContaining('A prefix'), findsNothing);

    await tester.tap(find.text('Session A').last);
    await tester.pump();
    expect(find.textContaining('A prefix'), findsOneWidget);
    expect(find.byType(ThoughtProcessButton), findsOneWidget);

    chat.persisted['session-a'] = [
      _message('a-user', 'session-a', 'user', 'prompt A'),
      _message('a-assistant', 'session-a', 'assistant', 'A durable answer'),
    ];
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.completed,
      fullContent: 'A durable answer',
    ));
    await tester.pump();
    await tester.pump();
    expect(find.textContaining('A durable answer'), findsOneWidget);

    await tester.tap(find.text('Session B').last);
    await tester.pump();
    expect(find.textContaining('A durable answer'), findsNothing);

    await tester.enterText(prompt, 'prompt B');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    chat.streams['session-b']!.add(const StreamEvent(
      type: StreamEventType.toolApprovalRequired,
      requestId: '9:call-failed',
      toolName: 'shell_exec',
      arguments: {'command': 'echo test'},
    ));
    await tester.pump();
    expect(find.text('Approval required: Run Command'), findsOneWidget);
    chat.streams['session-b']!.addError('fixture stream error');
    await tester.pump();
    expect(find.textContaining('Stream Error'), findsOneWidget);
    expect(find.text('Approval required: Run Command'), findsNothing);
    await chat.streams['session-b']!.close();
    await tester.pump();

    await tester.enterText(prompt, 'prompt B close');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    await chat.streams['session-b']!.close();
    await tester.pump();
    expect(
        find.textContaining('Stream closed before completion'), findsOneWidget);
  });

  testWidgets('cancelled stream preserves partial text and releases generation',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final chat = _ControlledChatRepository();
    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.docked,
          chatRepository: chat,
          settingsRepository: _FakeSettingsRepository(),
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final prompt = find.byType(TextField);
    await tester.enterText(prompt, 'cancel me');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.token,
      delta: 'partial answer',
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolApprovalRequired,
      requestId: '8:call-pending',
      toolName: 'write_file',
      arguments: {'path': 'draft.txt'},
    ));
    await tester.pump();
    expect(find.text('Approval required: Write File'), findsOneWidget);
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.cancelled,
    ));
    await tester.pump();

    expect(find.textContaining('partial answer'), findsOneWidget);
    expect(find.text('Stop Generation'), findsNothing);
    expect(find.text('Generation stopped. The partial response was kept.'),
        findsOneWidget);
    expect(find.text('Approval required: Write File'), findsNothing);
  });

  testWidgets('approval decisions resume or deny the matching tool request',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final chat = _ControlledChatRepository();
    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.docked,
          chatRepository: chat,
          settingsRepository: _FakeSettingsRepository(),
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final prompt = find.byType(TextField);
    await tester.enterText(prompt, 'edit a file');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();

    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolApprovalRequired,
      requestId: '12:call-write',
      toolName: 'write_file',
      arguments: {'path': 'notes.txt', 'content': 'hello'},
    ));
    await tester.pump();
    expect(find.text('Approval required: Write File'), findsOneWidget);
    expect(find.textContaining('notes.txt'), findsOneWidget);

    chat.nextApprovalError = StateError('bridge temporarily unavailable');
    await tester.tap(find.text('Approve'));
    await tester.pump();
    expect(find.textContaining('Decision failed:'), findsOneWidget);
    expect(find.textContaining('You can retry.'), findsOneWidget);

    final approveResolution = Completer<void>();
    chat.nextApprovalResolution = approveResolution;
    await tester.tap(find.text('Approve'));
    await tester.pump();
    expect(find.text('Sending decision…'), findsOneWidget);
    expect(chat.approvalCalls, ['12:call-write:true', '12:call-write:true']);

    approveResolution.complete();
    await tester.pump();
    expect(find.text('Approved. Waiting for the tool result.'), findsOneWidget);
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolStarted,
      toolCallId: 'call-write',
      toolName: 'write_file',
      arguments: {'path': 'notes.txt'},
    ));
    await tester.pump();
    expect(find.text('Approval required: Write File'), findsNothing);
    expect(find.text('Write File · running'), findsOneWidget);

    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolApprovalRequired,
      requestId: '12:call-delete',
      toolName: 'delete_file',
      arguments: {'path': 'notes.txt'},
    ));
    await tester.pump();
    await tester.tap(find.text('Deny'));
    await tester.pump();
    expect(chat.approvalCalls, [
      '12:call-write:true',
      '12:call-write:true',
      '12:call-delete:false',
    ]);
    expect(find.text('Denied. Waiting for the assistant to continue.'),
        findsOneWidget);
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolFinished,
      toolCallId: 'call-delete',
      toolName: 'delete_file',
      output: 'Tool execution was rejected by the user.',
      success: false,
    ));
    await tester.pump();
    expect(find.text('Approval required: delete_file'), findsNothing);
  });

  testWidgets('same-name tool cards keep reverse-completed outputs attached',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final chat = _ControlledChatRepository();
    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.docked,
          chatRepository: chat,
          settingsRepository: _FakeSettingsRepository(),
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final prompt = find.byType(TextField);
    await tester.enterText(prompt, 'read both files');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();

    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolStarted,
      toolCallId: 'call-a',
      toolName: 'read_file',
      arguments: {'path': 'a.txt'},
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolStarted,
      toolCallId: 'call-b',
      toolName: 'read_file',
      arguments: {'path': 'b.txt'},
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolFinished,
      toolCallId: 'call-b',
      toolName: 'read_file',
      output: 'b output',
      success: true,
      sources: [
        SourceEvidence(
          sourceId: 'live-source',
          url: 'https://example.org/live',
          title: 'Live evidence',
          snippet: 'A structured preview.',
          domain: 'example.org',
          provider: 'fixture',
          relevanceScore: 0.8,
          rankScore: 0.9,
          domainPriorScore: 0.5,
          legacyRatingCount: 0,
          domainPreference: null,
          preferenceAvailable: true,
        ),
      ],
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolStarted,
      toolCallId: 'call-c',
      toolName: 'read_file',
      arguments: {'path': 'c.txt'},
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolFinished,
      toolCallId: 'call-c',
      toolName: 'read_file',
      output: 'read failed',
      success: false,
    ));
    chat.streams['session-a']!.add(const StreamEvent(
      type: StreamEventType.toolFinished,
      toolCallId: 'call-a',
      toolName: 'read_file',
      output: 'a output',
      success: true,
    ));
    await tester.pump();

    expect(find.text('Read File'), findsNWidgets(2));
    expect(find.text('Read File · failed'), findsOneWidget);
    expect(find.text('Sources (1)'), findsOneWidget);
    expect(find.textContaining('call-a'), findsNothing);
    expect(find.textContaining('call-b'), findsNothing);

    await tester.tap(find.text('Read File').first);
    await tester.tap(find.text('Read File').last);
    await tester.pump();
    expect(find.text('a output'), findsOneWidget);
    expect(find.text('b output'), findsOneWidget);
    expect(find.text('{path: a.txt}'), findsOneWidget);
    expect(find.text('{path: b.txt}'), findsOneWidget);
    expect(find.textContaining('call-c'), findsNothing);
  });

  testWidgets('selection generation preserves the latest out-of-order request',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final chat = _ControlledChatRepository();
    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.docked,
          chatRepository: chat,
          settingsRepository: _FakeSettingsRepository(),
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final pending = Completer<List<MessageRecord>>();
    chat.nextHistory = pending;
    await tester.tap(find.text('Session B').last);
    await tester.pump();
    await tester.tap(find.text('Session A').last);
    await tester.pump();
    pending.complete(const []);
    await tester.pump();
    await tester.pump();

    expect(chat.switchCalls, ['session-b', 'session-a']);
    expect(find.text('Session A'), findsWidgets);
  });

  testWidgets('root session actions persist branch rename and exact deletion',
      (tester) async {
    tester.view.physicalSize = const Size(1600, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final chat = _ControlledChatRepository();
    chat.persisted['session-a'] = [
      _message('branch-source', 'session-a', 'user', 'Persisted branch point'),
    ];

    await tester.pumpWidget(
      MaterialApp(
        home: PiertanovaOverlayContainer(
          initialMode: OverlayMode.docked,
          chatRepository: chat,
          settingsRepository: _FakeSettingsRepository(),
          skillsRepository: _FakeSkillsRepository(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(chat.createCalls, 1, reason: 'one fresh boot session is created');

    await tester.tap(find.text('Session A').last);
    await tester.pumpAndSettle();
    expect(find.text('Persisted branch point'), findsOneWidget);
    await tester.tap(find.byTooltip('Branch from this message'));
    await tester.pumpAndSettle();
    expect(chat.branchCalls, ['branch-source']);
    expect(find.text('Branch from session-a'), findsWidgets);

    await tester.tap(find.byTooltip('Session actions').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Rename'));
    await tester.pumpAndSettle();
    await tester.enterText(
        _textFieldWithLabel('Session name'), '  Kept branch title  ');
    expect(
      tester
          .widget<TextField>(_textFieldWithLabel('Session name'))
          .controller!
          .text,
      '  Kept branch title  ',
    );
    await tester.pump();
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(chat.renameCalls, ['branch-1:Kept branch title']);
    expect(find.text('Kept branch title'), findsWidgets);

    Future<void> deleteTopSession() async {
      await tester.tap(find.byTooltip('Session actions').first);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Delete…'));
      await tester.pumpAndSettle();
      final confirmation = _textFieldWithLabel('Confirmation');
      await tester.enterText(confirmation, 'DELETE');
      await tester.pump();
      await tester.tap(find.text('Delete session'));
      await tester.pumpAndSettle();
    }

    await deleteTopSession();
    expect(chat.deleteCalls, ['branch-1:DELETE']);
    expect(find.text('Kept branch title'), findsNothing);
    expect(find.text('Persisted branch point'), findsOneWidget);

    // Delete both remaining sessions. The app must keep the returned None
    // state and wait for an explicit New Session action.
    await tester.tap(find.byTooltip('Session actions').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Delete…'));
    await tester.pumpAndSettle();
    await tester.enterText(_textFieldWithLabel('Confirmation'), 'DELETE');
    await tester.pump();
    await tester.tap(find.text('Delete session'));
    await tester.pumpAndSettle();
    await deleteTopSession();

    expect(chat.deleteCalls, [
      'branch-1:DELETE',
      'session-a:DELETE',
      'session-b:DELETE',
    ]);
    expect(chat.sessions, isEmpty);
    expect(chat.activeSessionId, isNull);
    expect(chat.createCalls, 1);
    expect(
        find.text(
            'No conversation history in this session yet. Send a message to begin.'),
        findsOneWidget);
  });
}
