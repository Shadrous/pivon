import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/ui/features/overlay/views/docked_view.dart';

Finder _textFieldWithLabel(String label) => find.byWidgetPredicate(
      (widget) => widget is TextField && widget.decoration?.labelText == label,
    );

const _sessions = [
  SessionRecord(
    id: 'session-a',
    title: 'Current session',
    createdAt: 1,
    updatedAt: 2,
  ),
  SessionRecord(
    id: 'session-b',
    title: 'Another session',
    createdAt: 1,
    updatedAt: 1,
  ),
];

DockedView _view({
  List<SessionRecord> sessions = _sessions,
  List<Map<String, dynamic>> messages = const [],
  Future<void> Function(String, String)? onRenameSession,
  Future<void> Function(String, String)? onDeleteSession,
  Future<void> Function(String)? onBranchFromMessage,
  bool Function(String)? onSubmitPrompt,
  ValueChanged<String>? onSelectSession,
}) =>
    DockedView(
      sessions: sessions,
      activeSessionId: 'session-a',
      onSelectSession: onSelectSession ?? (_) {},
      onNewSession: () {},
      onRenameSession: onRenameSession,
      onDeleteSession: onDeleteSession,
      onBranchFromMessage: onBranchFromMessage,
      messages: messages,
      activePrompt: '',
      streamingResponse: '',
      thoughtStream: '',
      isGenerating: false,
      isThinking: false,
      toolEvents: const [],
      contextStats: const ContextStats(
        sessionId: 'session-a',
        sessionTitle: 'Current session',
        isSummarizing: false,
        totalContext: 8192,
        generationReserve: 512,
        totalBranchMessages: 1,
        assembledTokens: 0,
        injectedMemoryChunks: 0,
        summaryCount: 0,
      ),
      skills: const [],
      config: const PiertanovaConfig(),
      hardwareProfile: const HardwareProfile(
        gpuName: 'Fixture GPU',
        vramTotalMb: 4096,
        modelWeightMb: 1000,
        safeContextSteps: [4096, 8192],
        safeLimit: 8192,
        defaultContext: 4096,
      ),
      onSubmitPrompt: onSubmitPrompt ?? (_) => true,
      onStop: () {},
      onOpenSettings: () {},
      onInstallSkill: (_) {},
    );

void main() {
  testWidgets('docked chat fits narrow, normal, and wide windows at large text',
      (tester) async {
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    for (final size in const [
      Size(430, 900),
      Size(1024, 900),
      Size(1920, 1080),
    ]) {
      tester.view.physicalSize = size;
      await tester.pumpWidget(
        MaterialApp(
          home: MediaQuery(
            data: const MediaQueryData(textScaler: TextScaler.linear(1.8)),
            child: Scaffold(body: SizedBox.expand(child: _view())),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull, reason: 'window $size');
      expect(find.text('Another session'), findsOneWidget);
      expect(find.byType(TextField), findsOneWidget);
      expect(
        find.byTooltip('Hide Inspector'),
        size.width >= 900 ? findsOneWidget : findsNothing,
      );
    }
  });

  testWidgets('session selection and message branching call persisted actions',
      (tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    String? selectedSession;
    String? branchedMessage;

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: _view(
            messages: const [
              {
                'id': 'message-1',
                'role': 'user',
                'content': 'Question to branch'
              },
            ],
            onSelectSession: (id) => selectedSession = id,
            onBranchFromMessage: (id) async {
              branchedMessage = id;
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Another session'));
    await tester.pump();
    expect(selectedSession, 'session-b');

    await tester.tap(find.byTooltip('Branch from this message'));
    await tester.pump();
    expect(branchedMessage, 'message-1');
    expect(find.byType(SelectableText), findsWidgets);
  });

  testWidgets('rejected busy send keeps the draft and accepted retry clears it',
      (tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    var acceptPrompt = false;
    String? submittedPrompt;

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: _view(
            onSubmitPrompt: (prompt) {
              submittedPrompt = prompt;
              return acceptPrompt;
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final composer = find.byType(TextField);
    await tester.enterText(composer, 'keep this prompt while busy');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(submittedPrompt, 'keep this prompt while busy');
    expect(tester.widget<TextField>(composer).controller!.text,
        'keep this prompt while busy');

    acceptPrompt = true;
    await tester.tap(find.byIcon(Icons.arrow_upward_rounded));
    await tester.pump();
    expect(tester.widget<TextField>(composer).controller!.text, isEmpty);
  });

  testWidgets('persisted reasoning stays collapsed until requested',
      (tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: _view(
            messages: const [
              {
                'id': 'assistant-1',
                'role': 'assistant',
                'content': 'The short answer.',
                'thought': 'Reasoning only appears on request.',
              },
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Thought Process'), findsOneWidget);
    expect(find.text('Reasoning only appears on request.'), findsNothing);
    await tester.tap(find.text('Thought Process'));
    await tester.pumpAndSettle();
    expect(find.text('Reasoning only appears on request.'), findsOneWidget);
    await tester.tap(find.text('Thought Process'));
    await tester.pumpAndSettle();
    expect(find.text('Reasoning only appears on request.'), findsNothing);
  });

  testWidgets('persisted tool traces keep call identity and selectable output',
      (tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: _view(
            messages: const [
              {
                'id': 'assistant-tools',
                'role': 'assistant',
                'content': '',
                'tool_calls_json':
                    '[{"id":"call-1","function":{"name":"read_file","arguments":"{\\"path\\":\\"notes.txt\\"}"}}]',
              },
              {
                'id': 'tool-result',
                'role': 'tool',
                'name': 'read_file',
                'tool_call_id': 'call-1',
                'content': 'Current file contents are visible here.',
              },
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Tool activity'), findsOneWidget);
    expect(find.text('Read File'), findsNWidgets(2));
    expect(find.textContaining('call-1'), findsNothing);
    expect(find.text('Current file contents are visible here.'), findsNothing);
    await tester.tap(find.text('Read File').last);
    await tester.pumpAndSettle();
    expect(
        find.text('Current file contents are visible here.'), findsOneWidget);
  });

  testWidgets('restored sources join only calls from their assistant turn',
      (tester) async {
    tester.view.physicalSize = const Size(430, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    Map<String, dynamic> source(String id, String title) => {
          'source_id': id,
          'url': 'https://example.org/$id',
          'title': title,
          'snippet': 'Preview $title',
          'domain': 'example.org',
          'provider': 'fixture',
          'relevance_score': 0.7,
          'rank_score': 0.8,
          'domain_prior_score': 0.5,
          'legacy_rating_count': 0,
          'domain_preference': null,
          'preference_available': true,
        };
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: _view(messages: [
          {'id': 'other-user', 'role': 'user', 'content': 'Older turn.'},
          {
            'id': 'result-other',
            'role': 'tool',
            'name': 'search',
            'tool_call_id': 'another-turn',
            'content': 'hidden unrelated result',
            'sources_json': jsonEncode([source('source-other', 'Other Turn')]),
          },
          {'id': 'search-user', 'role': 'user', 'content': 'Find evidence.'},
          {
            'id': 'assistant-search-request',
            'role': 'assistant',
            'content': '',
            'tool_calls_json': jsonEncode([
              {
                'id': 'call-one',
                'function': {'name': 'search'}
              },
              {
                'id': 'call-two',
                'function': {'name': 'search'}
              },
            ]),
          },
          {
            'id': 'result-one',
            'role': 'tool',
            'name': 'search',
            'tool_call_id': 'call-one',
            'content': 'hidden raw result one',
            'sources_json': jsonEncode([
              source('source-one',
                  'An exceptionally long source title for a narrow window'),
            ]),
          },
          {
            'id': 'result-two',
            'role': 'tool',
            'name': 'search',
            'tool_call_id': 'call-two',
            'content': 'hidden raw result two',
            'sources_json': jsonEncode([source('source-two', 'Source Two')]),
          },
          {
            'id': 'assistant-answer',
            'role': 'assistant',
            'content': 'Answer with useful citations.',
            'thought': 'The answer is grounded in these sources.',
          },
        ]),
      ),
    ));
    await tester.pumpAndSettle();

    expect(find.text('Thought Process'), findsOneWidget);
    expect(find.text('Sources (2)'), findsOneWidget);
    const longSourceTitle =
        'An exceptionally long source title for a narrow window';
    expect(find.text(longSourceTitle), findsNothing);
    expect(find.text('hidden raw result one'), findsNothing);
    await tester.tap(find.text('Sources (2)'));
    await tester.pumpAndSettle();
    expect(find.text(longSourceTitle), findsOneWidget);
    expect(find.text('Source Two'), findsOneWidget);
    expect(find.text('Other Turn'), findsNothing);
    await tester.tap(find.text('Thought Process'));
    await tester.pumpAndSettle();
    expect(
        find.text('The answer is grounded in these sources.'), findsOneWidget);
  });

  testWidgets('rename trims title and delete requires exact DELETE input',
      (tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });
    final renameCalls = <String>[];
    final deleteCalls = <String>[];

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: _view(
            onRenameSession: (id, title) async => renameCalls.add('$id:$title'),
            onDeleteSession: (id, confirmation) async =>
                deleteCalls.add('$id:$confirmation'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('Session actions').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Rename'));
    await tester.pumpAndSettle();
    await tester.enterText(
        _textFieldWithLabel('Session name'), '  Renamed title  ');
    expect(
      tester
          .widget<TextField>(_textFieldWithLabel('Session name'))
          .controller!
          .text,
      '  Renamed title  ',
    );
    await tester.pump();
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(renameCalls, ['session-a:Renamed title']);

    await tester.tap(find.byTooltip('Session actions').first);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Delete…'));
    await tester.pumpAndSettle();
    final confirmation = _textFieldWithLabel('Confirmation');
    await tester.enterText(confirmation, 'delete');
    await tester.pump();
    final deleteButton = find.widgetWithText(TextButton, 'Delete session');
    expect(tester.widget<TextButton>(deleteButton).onPressed, isNull);
    expect(deleteCalls, isEmpty);

    await tester.enterText(confirmation, 'DELETE');
    await tester.pump();
    expect(tester.widget<TextButton>(deleteButton).onPressed, isNotNull);
    await tester.tap(deleteButton);
    await tester.pumpAndSettle();
    expect(deleteCalls, ['session-a:DELETE']);
  });
}
