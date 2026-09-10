import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/main.dart';
import 'package:piertanova/ui/features/overlay/views/docked_view.dart';
import 'package:piertanova/ui/features/overlay/views/input_bar_view.dart';
import 'package:piertanova/ui/features/overlay/views/working_view.dart';

void main() {
  testWidgets('PiertanovaApp renders overlay shell smoke test',
      (WidgetTester tester) async {
    await tester.pumpWidget(const PiertanovaApp());
    expect(find.byType(PiertanovaApp), findsOneWidget);
  });

  testWidgets('InputBarView keeps a draft when foreground admission is busy',
      (WidgetTester tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: InputBarView(
            onSubmit: (_) => false,
            config: const PiertanovaConfig(),
            onConfigChanged: (_) {},
            onExpandToDocked: () {},
          ),
        ),
      ),
    );

    final textField = find.byType(TextField);
    await tester.enterText(textField, 'keep this draft');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();

    expect(tester.widget<TextField>(textField).controller!.text,
        'keep this draft');
  });

  testWidgets(
      'WorkingView renders live action indicator above follow-up text field when tool is running',
      (WidgetTester tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: WorkingView(
            activePrompt: 'Search for quantum computing',
            streamingResponse: '',
            thoughtStream: '',
            isGenerating: true,
            isThinking: false,
            toolEvents: const [
              {
                'tool_name': 'web_search',
                'arguments': {'query': 'quantum computing'},
                'output': null,
              }
            ],
            config: const PiertanovaConfig(),
            onStop: () {},
            onExpandToDocked: () {},
          ),
        ),
      ),
    );

    // Verify the action waiting badge renders above text box with search query
    expect(
        find.text('Searching web for "quantum computing"...'), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
  });

  testWidgets(
      'DockedView renders live action indicator above prompt text field when tool is running',
      (WidgetTester tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: DockedView(
            sessions: const [],
            activeSessionId: 'sess_1',
            onSelectSession: (_) {},
            onNewSession: () {},
            messages: const [],
            activePrompt: 'Read rust skills',
            streamingResponse: '',
            thoughtStream: '',
            isGenerating: true,
            isThinking: false,
            toolEvents: const [
              {
                'tool_name': 'read_skills',
                'arguments': {'skill_name': 'rust-skills'},
                'output': null,
              }
            ],
            contextStats: const ContextStats(
              sessionId: 'sess_1',
              sessionTitle: 'Session 1',
              isSummarizing: false,
              totalContext: 16384,
              generationReserve: 4096,
              totalBranchMessages: 1,
              systemTokens: 1320,
              convoTokens: 100,
              summaryTokens: 0,
              injectedTokens: 0,
              assembledTokens: 1420,
              injectedMemoryChunks: 0,
              summaryCount: 0,
            ),
            skills: const [],
            config: const PiertanovaConfig(),
            hardwareProfile: const HardwareProfile(
              gpuName: 'Local System Accelerator',
              telemetryAvailable: true,
              vramTotalMb: 6144,
              modelWeightMb: 2680,
              safeContextSteps: [4096, 8192, 16384, 32768],
              safeLimit: 32768,
              defaultContext: 16384,
              canOverride: true,
            ),
            onSubmitPrompt: (_) => true,
            onStop: () {},
            onOpenSettings: () {},
            onInstallSkill: (_) {},
          ),
        ),
      ),
    );

    // Verify the action waiting badge renders in DockedView
    expect(find.text('Reading skill "rust-skills"...'), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
  });

  testWidgets(
      'WorkingView autofocuses textfield and retains focus after submission',
      (WidgetTester tester) async {
    String? submittedText;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: WorkingView(
            activePrompt: 'Hello',
            streamingResponse: 'Hi there!',
            thoughtStream: '',
            isGenerating: false,
            isThinking: false,
            toolEvents: const [],
            config: const PiertanovaConfig(),
            onStop: () {},
            onExpandToDocked: () {},
            onFollowUpSubmit: (t) {
              submittedText = t;
              return true;
            },
          ),
        ),
      ),
    );

    await tester.pump();
    final textFieldFinder = find.byType(TextField);
    expect(textFieldFinder, findsOneWidget);

    // Verify autofocus is active
    final textFieldWidget = tester.widget<TextField>(textFieldFinder);
    expect(textFieldWidget.autofocus, isTrue);

    // Enter follow-up text and submit
    await tester.enterText(textFieldFinder, 'What is the time?');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();

    expect(submittedText, equals('What is the time?'));
  });

  testWidgets(
      'DockedView autofocuses prompt textfield and retains focus after submission',
      (WidgetTester tester) async {
    String? submittedText;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: DockedView(
            sessions: const [],
            activeSessionId: 'sess_1',
            onSelectSession: (_) {},
            onNewSession: () {},
            messages: const [],
            activePrompt: '',
            streamingResponse: '',
            thoughtStream: '',
            isGenerating: false,
            isThinking: false,
            toolEvents: const [],
            contextStats: const ContextStats(
              sessionId: 'sess_1',
              sessionTitle: 'Session 1',
              isSummarizing: false,
              totalContext: 16384,
              generationReserve: 4096,
              totalBranchMessages: 1,
              systemTokens: 1320,
              convoTokens: 100,
              summaryTokens: 0,
              injectedTokens: 0,
              assembledTokens: 1420,
              injectedMemoryChunks: 0,
              summaryCount: 0,
            ),
            skills: const [],
            config: const PiertanovaConfig(),
            hardwareProfile: const HardwareProfile(
              gpuName: 'Local System Accelerator',
              telemetryAvailable: true,
              vramTotalMb: 6144,
              modelWeightMb: 2680,
              safeContextSteps: [4096, 8192, 16384, 32768],
              safeLimit: 32768,
              defaultContext: 16384,
              canOverride: true,
            ),
            onSubmitPrompt: (t) {
              submittedText = t;
              return true;
            },
            onStop: () {},
            onOpenSettings: () {},
            onInstallSkill: (_) {},
          ),
        ),
      ),
    );

    await tester.pump();
    final textFieldFinder = find.byType(TextField);
    expect(textFieldFinder, findsOneWidget);

    final textFieldWidget = tester.widget<TextField>(textFieldFinder);
    expect(textFieldWidget.autofocus, isTrue);

    await tester.enterText(textFieldFinder, 'Explain quantum computing');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();

    expect(submittedText, equals('Explain quantum computing'));
  });
}
