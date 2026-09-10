import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/models/stream_event.dart';
import 'package:piertanova/data/repositories/chat_repository.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/repositories/skills_repository.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/main.dart';
import 'package:piertanova/ui/core/widgets/thought_process_button.dart';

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
  final List<String> switchCalls = [];
  Completer<List<MessageRecord>>? nextHistory;

  _ControlledChatRepository() {
    persisted['session-a'] = [];
    persisted['session-b'] = [];
  }

  @override
  Future<List<SessionRecord>> listSessions() async => [sessionA, sessionB];

  @override
  Future<SessionRecord> createSession([String? title]) async => sessionA;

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
        sessionId: 'session-a',
        sessionTitle: 'Session A',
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
    chat.streams['session-b']!.addError('fixture stream error');
    await tester.pump();
    expect(find.textContaining('Stream Error'), findsOneWidget);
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
}
