import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/ui/core/widgets/context_meter.dart';

void main() {
  group('ContextMeter Widget Tests', () {
    testWidgets(
        'renders the backend usage estimate without a hardcoded clamp',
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

      // Verify backend component estimates are retained.
      expect(find.text('System (~412)'), findsOneWidget);
      expect(find.text('Chat (~850)'), findsOneWidget);
      expect(find.text('CONTEXT BUDGET'), findsOneWidget);

      // Usage and ratio are estimates against the configured context limit.
      expect(find.textContaining('~1262 / 16K tokens (~7.7%)'), findsOneWidget);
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
        systemTokens: 812, // Base prompt + tool schema footprint
        skillsTokens: 508,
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

      expect(find.text('System (~812)'), findsOneWidget);
      expect(find.text('Skills (~508)'), findsOneWidget);
      expect(find.text('Chat (~380)'), findsOneWidget);
      expect(find.textContaining('~1700 / 16K tokens (~10.4%)'), findsOneWidget);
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

  });
}
