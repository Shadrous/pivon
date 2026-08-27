import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/ui/core/widgets/context_meter.dart';

void main() {
  group('ContextMeter Widget Tests', () {
    testWidgets(
        'renders exact backend systemTokens value without hardcoded clamp',
        (tester) async {
      const stats = ContextStats(
        sessionId: 'sess_test',
        sessionTitle: 'Test Session',
        isSummarizing: false,
        totalContext: 16384,
        generationReserve: 4096,
        totalBranchMessages: 4,
        systemTokens: 412, // Distinct non-350 backend value
        convoTokens: 850,
        summaryTokens: 0,
        injectedTokens: 0,
        assembledTokens: 1262,
        injectedMemoryChunks: 0,
        summaryCount: 0,
      );

      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(
            body: ContextMeter(stats: stats, isCompact: false),
          ),
        ),
      );

      // Verify exact system token match
      expect(find.text('System (~412)'), findsOneWidget);
      expect(find.text('Chat (~850)'), findsOneWidget);
      expect(find.text('CONTEXT BUDGET'), findsOneWidget);

      // Verify header ratio calculation: 1262 / 16K (7.7%)
      expect(find.textContaining('1262 / 16K tokens (7.7%)'), findsOneWidget);
    });

    testWidgets(
        'renders full harness and skills footprint accurately (>1000 tokens)',
        (tester) async {
      const stats = ContextStats(
        sessionId: 'sess_harness',
        sessionTitle: 'Full Harness Session',
        isSummarizing: false,
        totalContext: 16384,
        generationReserve: 4096,
        totalBranchMessages: 2,
        systemTokens:
            1320, // Real grounded prompt + skills + tools schema footprint
        convoTokens: 380,
        summaryTokens: 0,
        injectedTokens: 0,
        assembledTokens: 1700,
        injectedMemoryChunks: 0,
        summaryCount: 0,
      );

      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(
            body: ContextMeter(stats: stats, isCompact: false),
          ),
        ),
      );

      expect(find.text('System (~1320)'), findsOneWidget);
      expect(find.text('Chat (~380)'), findsOneWidget);
      expect(find.textContaining('1700 / 16K tokens (10.4%)'), findsOneWidget);
    });

    testWidgets('renders summarizing indicator when isSummarizing is true',
        (tester) async {
      const stats = ContextStats(
        sessionId: 'sess_test',
        sessionTitle: 'Test Session',
        isSummarizing: true,
        totalContext: 16384,
        generationReserve: 4096,
        totalBranchMessages: 12,
        systemTokens: 350,
        convoTokens: 4200,
        summaryTokens: 800,
        injectedTokens: 300,
        assembledTokens: 5650,
        injectedMemoryChunks: 1,
        summaryCount: 2,
      );

      await tester.pumpWidget(
        const MaterialApp(
          home: Scaffold(
            body: ContextMeter(stats: stats, isCompact: false),
          ),
        ),
      );

      expect(find.text('Compacting...'), findsOneWidget);
      expect(find.text('Summaries (~800)'), findsOneWidget);
      expect(find.text('RAG (~300)'), findsOneWidget);
    });

    test(
        'RustBridgeService computes dynamic token counts based on actual message content',
        () async {
      final bridge = RustBridgeService();

      // Short greeting message (1-2 words)
      final shortMessages = [
        {'role': 'user', 'content': 'Hi'},
        {'role': 'assistant', 'content': 'Hello!'},
      ];
      final shortStats = await bridge.getContextStats(messages: shortMessages);

      // Long message with code and markdown
      final longMessages = [
        {
          'role': 'user',
          'content':
              'Write a 2000 word essay with code samples and complex punctuation.'
        },
        {
          'role': 'assistant',
          'content': 'Here is the detailed essay: ' * 100 +
              '```rust\nfn main() { println!("Hello world!"); }\n```',
          'thought':
              'Planning and structuring paragraphs carefully across 10 sections...',
        },
      ];
      final longStats = await bridge.getContextStats(messages: longMessages);

      // Verify token counts are dynamic and not fixed at 240
      expect(shortStats.convoTokens, lessThan(30)); // Short message ~10 tokens
      expect(
          longStats.convoTokens, greaterThan(500)); // Long message >500 tokens
      expect(shortStats.convoTokens, isNot(equals(longStats.convoTokens)));
      expect(shortStats.totalBranchMessages, 2);
      expect(longStats.totalBranchMessages, 2);
    });
  });
}
