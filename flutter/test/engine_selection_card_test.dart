import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/engine_setup_model.dart';
import 'package:piertanova/ui/features/setup/widgets/engine_selection_card.dart';

const _mlxChat = '/models/mlx/LFM3-Omni-2B-MLX-8bit';

EngineOption _option(
  String kind, {
  bool installed = true,
  bool available = true,
  bool prerequisitesMet = true,
}) {
  final managed = kind != engineOpenaiCompatible;
  return EngineOption(
    kind: kind,
    displayName: switch (kind) {
      engineLlamaCpp => 'llama.cpp',
      engineOmlx => 'oMLX',
      _ => 'external OpenAI-compatible server',
    },
    managed: managed,
    available: available,
    installed: managed ? installed : null,
    installedPath: installed ? '/bin/$kind' : null,
    formats: kind == engineOmlx ? const ['mlx'] : const ['gguf'],
    modelSelection: switch (kind) {
      engineOmlx => 'folder',
      engineLlamaCpp => 'file',
      _ => 'name',
    },
    install: kind == engineOmlx && !installed
        ? EngineInstallInfo(
            commands: const [
              'brew tap jundot/omlx https://github.com/jundot/omlx',
              'brew install jundot/omlx/omlx',
            ],
            prerequisitesMet: prerequisitesMet,
            prerequisiteDetail: prerequisitesMet
                ? null
                : 'Homebrew is required (https://brew.sh).',
          )
        : null,
    detail: '$kind detail',
  );
}

const _mlxOnLlama = EngineCompatibilityIssue(
  role: 'chat',
  engine: engineLlamaCpp,
  modelPath: _mlxChat,
  reason:
      'LFM3-Omni-2B-MLX-8bit is an MLX chat model; llama.cpp can\'t run it.',
  resolutions: [
    EngineResolution(
        kind: 'switch_engine',
        engine: engineOmlx,
        description: 'switch to oMLX'),
    EngineResolution(
        kind: 'choose_another_model',
        role: 'chat',
        description: 'choose a different chat model'),
  ],
);

class _FakeEngineBackend {
  _FakeEngineBackend({
    required this.options,
    required this.selection,
    this.savedIssues = const [],
  });

  List<EngineOption> options;
  EngineSelection selection;
  List<EngineCompatibilityIssue> savedIssues;
  final saves = <EngineSelection>[];
  final installs = <String>[];
  final pickerCalls = <(bool, String)>[];
  String? pickerResult = '/models/mlx/other-model';
  int polls = 0;

  EngineSetupCallbacks callbacks() => EngineSetupCallbacks(
        load: () async => EngineSetup(
            options: options, selection: selection, issues: savedIssues),
        save: (selection) async {
          saves.add(selection);
          final incompatible = selection.kind == engineLlamaCpp &&
              selection.chatModelPath.contains('/mlx/');
          if (incompatible) {
            return EngineSaveResult(
                saved: false,
                issues: const [_mlxOnLlama],
                selection: selection);
          }
          this.selection = selection;
          savedIssues = const [];
          return EngineSaveResult(
              saved: true, issues: const [], selection: selection);
        },
        startInstall: (engine) async {
          installs.add(engine);
          return const EngineInstallStatus(
            operationId: 7,
            engine: engineOmlx,
            phase: EngineInstallPhase.running,
            currentCommand: 'brew install jundot/omlx/omlx',
            logTail: ['==> Downloading'],
            error: null,
            installedPath: null,
          );
        },
        pollInstall: (id) async {
          polls++;
          options = [
            _option(engineLlamaCpp),
            _option(engineOmlx),
            _option(engineOpenaiCompatible),
          ];
          return const EngineInstallStatus(
            operationId: 7,
            engine: engineOmlx,
            phase: EngineInstallPhase.completed,
            currentCommand: 'brew install jundot/omlx/omlx',
            logTail: ['==> Installed'],
            error: null,
            installedPath: '/opt/homebrew/bin/omlx',
          );
        },
        cancelInstall: (id) async => throw UnimplementedError(),
        pickModel: ({required bool folder, required String role}) async {
          pickerCalls.add((folder, role));
          return pickerResult;
        },
      );
}

Future<void> _pump(WidgetTester tester, _FakeEngineBackend backend,
    {void Function(String)? onSaved}) async {
  tester.view.physicalSize = const Size(1000, 1600);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  await tester.pumpWidget(MaterialApp(
    home: Scaffold(
      body: SingleChildScrollView(
        child: EngineSelectionCard(
          callbacks: backend.callbacks(),
          onSaved: onSaved,
          installPollInterval: const Duration(milliseconds: 10),
        ),
      ),
    ),
  ));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
      'incompatible save prompts with the reason, switching asks before installing',
      (tester) async {
    final backend = _FakeEngineBackend(
      options: [
        _option(engineLlamaCpp),
        _option(engineOmlx, installed: false),
        _option(engineOpenaiCompatible),
      ],
      selection: const EngineSelection(
        kind: engineLlamaCpp,
        embeddingKind: engineLlamaCpp,
        chatModelPath: _mlxChat,
        embeddingModelPath: '',
      ),
    );
    await _pump(tester, backend);

    await tester.tap(find.byKey(const ValueKey('engine-save')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('engine-issues-dialog')), findsOneWidget);
    expect(find.text(_mlxOnLlama.reason), findsOneWidget);
    expect(find.text('Switch to oMLX'), findsOneWidget);
    expect(find.text('Choose a different chat model'), findsOneWidget);
    expect(backend.selection.kind, engineLlamaCpp,
        reason: 'an incompatible selection is never saved');

    await tester.tap(find.text('Switch to oMLX'));
    await tester.pumpAndSettle();

    // oMLX is not installed: consent is requested with the exact commands.
    expect(find.text('Install oMLX?'), findsOneWidget);
    expect(find.text('brew install jundot/omlx/omlx'), findsOneWidget);
    expect(backend.installs, isEmpty);

    await tester.tap(find.byKey(const ValueKey('engine-install-confirm')));
    await tester.pump();
    expect(backend.installs, [engineOmlx]);
    await tester.pump(const Duration(milliseconds: 20));
    await tester.pumpAndSettle();
    expect(backend.polls, greaterThan(0));
    expect(find.textContaining('Installed at /opt/homebrew/bin/omlx'),
        findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('engine-save')));
    await tester.pumpAndSettle();
    expect(backend.saves.last.kind, engineOmlx);
    expect(backend.selection.kind, engineOmlx);
    expect(find.text('Engine and models saved.'), findsOneWidget);
  });

  testWidgets('declining the install prompt installs nothing', (tester) async {
    final backend = _FakeEngineBackend(
      options: [
        _option(engineLlamaCpp),
        _option(engineOmlx, installed: false),
        _option(engineOpenaiCompatible),
      ],
      selection: const EngineSelection(
        kind: engineLlamaCpp,
        embeddingKind: engineLlamaCpp,
        chatModelPath: '/models/chat.gguf',
        embeddingModelPath: '',
      ),
    );
    await _pump(tester, backend);
    await tester.tap(find.byKey(const ValueKey('engine-install-omlx')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(backend.installs, isEmpty);
  });

  testWidgets('install stays disabled when Homebrew is missing',
      (tester) async {
    final backend = _FakeEngineBackend(
      options: [
        _option(engineLlamaCpp),
        _option(engineOmlx, installed: false, prerequisitesMet: false),
        _option(engineOpenaiCompatible),
      ],
      selection: const EngineSelection(
        kind: engineLlamaCpp,
        embeddingKind: engineLlamaCpp,
        chatModelPath: '/models/chat.gguf',
        embeddingModelPath: '',
      ),
    );
    await _pump(tester, backend);
    await tester.tap(find.byKey(const ValueKey('engine-install-omlx')));
    await tester.pumpAndSettle();
    expect(
        find.text('Homebrew is required (https://brew.sh).'), findsOneWidget);
    final confirm = tester.widget<FilledButton>(
        find.byKey(const ValueKey('engine-install-confirm')));
    expect(confirm.onPressed, isNull);
  });

  testWidgets('choosing another model opens the picker for that role',
      (tester) async {
    final backend = _FakeEngineBackend(
      options: [
        _option(engineLlamaCpp),
        _option(engineOmlx),
        _option(engineOpenaiCompatible),
      ],
      selection: const EngineSelection(
        kind: engineLlamaCpp,
        embeddingKind: engineLlamaCpp,
        chatModelPath: _mlxChat,
        embeddingModelPath: '',
      ),
    );
    backend.pickerResult = '/models/gemma.gguf';
    await _pump(tester, backend);
    await tester.tap(find.byKey(const ValueKey('engine-save')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Choose a different chat model'));
    await tester.pumpAndSettle();

    expect(backend.pickerCalls, [(false, 'chat')],
        reason: 'llama.cpp models are picked as files');
    final field = tester
        .widget<TextField>(find.byKey(const ValueKey('engine-chat-model')));
    expect(field.controller!.text, '/models/gemma.gguf');
  });

  testWidgets('saved incompatible selection is shown on open and save reports',
      (tester) async {
    String? savedKind;
    final backend = _FakeEngineBackend(
      options: [
        _option(engineLlamaCpp),
        _option(engineOmlx),
        _option(engineOpenaiCompatible),
      ],
      selection: const EngineSelection(
        kind: engineOmlx,
        embeddingKind: engineOmlx,
        chatModelPath: _mlxChat,
        embeddingModelPath: '/models/mlx/embeddinggemma-2-oQ8e',
      ),
      savedIssues: const [
        EngineCompatibilityIssue(
          role: 'embedding',
          engine: engineOmlx,
          modelPath: '/elsewhere/embeddinggemma-2-oQ8e',
          reason: 'oMLX serves one models folder; put the embedding model '
              'in /models/mlx next to the chat model.',
          resolutions: [
            EngineResolution(
                kind: 'choose_another_model',
                role: 'embedding',
                description: 'choose a different embedding model'),
          ],
        ),
      ],
    );
    await _pump(tester, backend, onSaved: (kind) => savedKind = kind);

    expect(find.byKey(const ValueKey('engine-saved-issues')), findsOneWidget);
    expect(
        find.textContaining('oMLX serves one models folder'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('engine-save')));
    await tester.pumpAndSettle();
    expect(savedKind, engineOmlx);
    expect(find.byKey(const ValueKey('engine-saved-issues')), findsNothing);
  });

  test('resolutions apply to the right role', () {
    const selection = EngineSelection(
      kind: engineLlamaCpp,
      embeddingKind: engineLlamaCpp,
      chatModelPath: 'a',
      embeddingModelPath: 'b',
    );
    expect(
      const EngineResolution(
              kind: 'add_engine_for_role',
              engine: engineOmlx,
              role: 'embedding',
              description: '')
          .applyTo(selection, 'embedding'),
      selection.copyWith(embeddingKind: engineOmlx),
    );
    expect(
      const EngineResolution(
              kind: 'use_engine_for_both', engine: engineOmlx, description: '')
          .applyTo(selection, 'embedding'),
      selection.copyWith(kind: engineOmlx, embeddingKind: engineOmlx),
    );
    expect(
      const EngineResolution(
              kind: 'switch_engine', engine: engineOmlx, description: '')
          .applyTo(selection, 'chat'),
      selection.copyWith(kind: engineOmlx),
    );
  });
}
