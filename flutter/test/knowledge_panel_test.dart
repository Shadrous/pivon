import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/knowledge_embedding_status_model.dart';
import 'package:piertanova/data/models/knowledge_ingestion_stats_model.dart';
import 'package:piertanova/data/models/knowledge_search_result_model.dart';
import 'package:piertanova/data/repositories/knowledge_repository.dart';
import 'package:piertanova/ui/features/knowledge/widgets/knowledge_panel.dart';

class _KnowledgeRepository implements KnowledgeRepository {
  KnowledgeEmbeddingStatusModel status = const KnowledgeEmbeddingStatusModel(
    phase: KnowledgeEmbeddingPhase.ready,
  );
  int statusCalls = 0;
  int indexCalls = 0;
  int searchCalls = 0;
  Future<KnowledgeIngestionStatsModel> Function(String path)? indexAction;
  Future<List<KnowledgeSearchResultModel>> Function(String query)? searchAction;
  Future<KnowledgeEmbeddingStatusModel> Function()? statusAction;

  @override
  Future<KnowledgeEmbeddingStatusModel> getEmbeddingBackendStatus() async {
    statusCalls++;
    final action = statusAction;
    return action == null ? status : await action();
  }

  @override
  Future<KnowledgeIngestionStatsModel> indexFolder(String path) async {
    indexCalls++;
    final action = indexAction;
    return action == null ? _stats() : await action(path);
  }

  @override
  Future<List<KnowledgeSearchResultModel>> search(String query,
      {int topK = 5}) async {
    searchCalls++;
    final action = searchAction;
    return action == null
        ? <KnowledgeSearchResultModel>[_result()]
        : await action(query);
  }
}

KnowledgeIngestionStatsModel _stats({
  int indexed = 0,
  int skipped = 0,
  int failed = 0,
  List<String> failures = const [],
}) =>
    KnowledgeIngestionStatsModel(
      filesIndexed: indexed,
      filesSkipped: skipped,
      chunksCreated: indexed * 2,
      filesRemoved: 0,
      filesFailed: failed,
      failures: failures,
      elapsedMs: 12,
    );

KnowledgeSearchResultModel _result() => const KnowledgeSearchResultModel(
      chunkId: 'chunk-1',
      documentPath: 'C:/notes/project.md',
      chunkIndex: 0,
      startLine: 7,
      endLine: 11,
      score: 0.713,
      content: 'The local project uses Rust-owned persistence.',
    );

Future<void> _pumpKnowledge(
  WidgetTester tester,
  _KnowledgeRepository repository, {
  Future<String?> Function()? pickDirectory,
  VoidCallback? onConfigureEmbedding,
  double width = 760,
  double textScale = 1,
}) async {
  tester.view.physicalSize = Size(width, 900);
  tester.view.devicePixelRatio = 1;
  tester.platformDispatcher.textScaleFactorTestValue = textScale;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: KnowledgePanel(
          repository: repository,
          onConfigureEmbedding: onConfigureEmbedding ?? () {},
          pickDirectory: pickDirectory ?? () async => 'C:/notes',
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
}

FilledButton _searchButton(WidgetTester tester) => tester.widget<FilledButton>(
      find.ancestor(
        of: find.text('Search'),
        matching: find.byType(FilledButton),
      ),
    );

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets(
      'initial status reports missing backend and opens real setup action',
      (tester) async {
    final repository = _KnowledgeRepository()
      ..status = const KnowledgeEmbeddingStatusModel(
        phase: KnowledgeEmbeddingPhase.missing,
        detail: 'embedding model file is missing',
      );
    var setupOpens = 0;
    await _pumpKnowledge(
      tester,
      repository,
      onConfigureEmbedding: () => setupOpens++,
    );

    expect(repository.statusCalls, 1);
    expect(find.text('Embedding model needs setup'), findsOneWidget);
    expect(find.text('Open embedding setup'), findsOneWidget);
    await tester.tap(find.text('Open embedding setup'));
    expect(setupOpens, 1);
    expect(find.text('Choose folder'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'indexing shows honest busy state, suppresses repeats and lists partial failures',
      (tester) async {
    final repository = _KnowledgeRepository();
    final response = Completer<KnowledgeIngestionStatsModel>();
    repository.indexAction = (_) => response.future;
    await _pumpKnowledge(tester, repository);

    final choose = find.text('Choose folder');
    await tester.tap(choose);
    await tester.pump();
    expect(repository.indexCalls, 1);
    expect(find.text('Indexing with the Rust runtime…'), findsOneWidget);
    expect(find.textContaining('%'), findsNothing);

    final busyChoose = find.text('Indexing…');
    if (busyChoose.evaluate().isNotEmpty) await tester.tap(busyChoose);
    expect(repository.indexCalls, 1);

    response.complete(_stats(
      indexed: 3,
      skipped: 1,
      failed: 1,
      failures: const ['C:/notes/private.md: file could not be read'],
    ));
    await tester.pumpAndSettle();
    expect(find.text('Index completed with skipped files'), findsOneWidget);
    expect(find.textContaining('3 files indexed'), findsOneWidget);
    expect(find.textContaining('1 file need attention'), findsOneWidget);
    expect(find.textContaining('private.md'), findsOneWidget);

    var retrySucceeds = false;
    repository.indexAction = (_) async {
      if (!retrySucceeds) throw StateError('storage unavailable');
      return _stats(indexed: 4);
    };
    await tester.tap(find.text('Choose folder'));
    await tester.pumpAndSettle();
    expect(find.textContaining('storage unavailable'), findsOneWidget);
    expect(
        find.textContaining('Last completed folder: C:/notes'), findsOneWidget);
    expect(find.textContaining('private.md'), findsOneWidget);

    retrySucceeds = true;
    await tester.tap(find.text('Retry indexing'));
    await tester.pumpAndSettle();
    expect(repository.indexCalls, 3);
    expect(find.text('Index complete'), findsOneWidget);
    expect(find.textContaining('4 files indexed'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('search errors explain rebuild recovery and retain prior results',
      (tester) async {
    final repository = _KnowledgeRepository();
    await _pumpKnowledge(tester, repository, width: 560);
    await tester.enterText(find.byType(TextField), 'local persistence');
    await tester.pumpAndSettle();
    expect(find.text('CPU search is ready'), findsOneWidget);
    expect(_searchButton(tester).onPressed, isNotNull);
    await tester.tap(find.text('Search'));
    await tester.pumpAndSettle();
    expect(find.textContaining('project.md'), findsOneWidget);

    repository.searchAction = (_) async => throw StateError(
          'RAG index requires rebuild: vector generation changed',
        );
    await tester.enterText(find.byType(TextField), 'second query');
    await tester.tap(find.text('Search'));
    await tester.pumpAndSettle();
    expect(find.textContaining('needs rebuilding'), findsOneWidget);
    expect(find.textContaining('Showing previous results for'), findsOneWidget);
    expect(find.textContaining('project.md'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('search keyboard submission and narrow enlarged layout work',
      (tester) async {
    final repository = _KnowledgeRepository();
    await _pumpKnowledge(tester, repository, width: 360, textScale: 1.25);
    await tester.enterText(find.byType(TextField), 'keyboard query');
    await tester.testTextInput.receiveAction(TextInputAction.search);
    await tester.pumpAndSettle();

    expect(repository.searchCalls, 1);
    expect(find.text('Search'), findsOneWidget);
    expect(find.textContaining('project.md'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('empty search results show the genuine empty response',
      (tester) async {
    final repository = _KnowledgeRepository()
      ..searchAction = (_) async => const [];
    await _pumpKnowledge(tester, repository);
    await tester.enterText(find.byType(TextField), 'no matching passages');
    await tester.pumpAndSettle();
    expect(find.text('CPU search is ready'), findsOneWidget);
    expect(_searchButton(tester).onPressed, isNotNull);
    await tester.tap(find.text('Search'));
    await tester.pumpAndSettle();

    expect(repository.searchCalls, 1);
    expect(find.text('No matching passages'), findsOneWidget);
    expect(find.text('Try different words or index another local folder.'),
        findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('empty search and failed status refresh stay unavailable-aware',
      (tester) async {
    final repository = _KnowledgeRepository()
      ..statusAction =
          () async => throw StateError('configured runtime unavailable');
    await _pumpKnowledge(tester, repository);

    expect(find.textContaining('Status unavailable:'), findsOneWidget);
    expect(find.text('CPU search status unavailable'), findsOneWidget);
    expect(find.text('Open embedding setup'), findsOneWidget);
    final searchButton = tester.widget<FilledButton>(
      find.ancestor(
        of: find.text('Search'),
        matching: find.byType(FilledButton),
      ),
    );
    expect(searchButton.onPressed, isNull);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    expect(tester.takeException(), isNull);
  });

  testWidgets('search remains disabled until a non-empty query is entered',
      (tester) async {
    final repository = _KnowledgeRepository();
    await _pumpKnowledge(tester, repository);

    FilledButton searchButton() => tester.widget<FilledButton>(
          find.ancestor(
            of: find.text('Search'),
            matching: find.byType(FilledButton),
          ),
        );

    expect(searchButton().onPressed, isNull);
    await tester.enterText(find.byType(TextField), '   ');
    await tester.pump();
    expect(searchButton().onPressed, isNull);
    await tester.enterText(find.byType(TextField), 'local notes');
    await tester.pump();
    expect(searchButton().onPressed, isNotNull);
    expect(repository.searchCalls, 0);
  });
}
