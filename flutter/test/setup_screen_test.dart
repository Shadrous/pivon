import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/models/setup_status_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/repositories/chat_repository.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/repositories/skills_repository.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/main.dart';
import 'package:piertanova/ui/features/overlay/views/input_bar_view.dart';
import 'package:piertanova/ui/features/settings/views/settings_dialog.dart';
import 'package:piertanova/ui/features/setup/views/setup_screen.dart';

void main() {
  testWidgets('shows optional service failures without blocking local chat',
      (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        onRefresh: () async => _status(),
        onSavePaths: (_) async => _status(),
        onOpenOfficialLink: (_) {},
      ),
    ));
    await tester.pumpAndSettle();

    expect(find.text('Local chat is ready'), findsOneWidget);
    expect(find.textContaining('Local chat can still work'), findsOneWidget);
    expect(find.text('Blocked offline'), findsOneWidget);
    expect(find.text('Optional'), findsAtLeastNWidgets(2));
    final unknownRunning =
        find.byKey(const Key('setup_observation_searxng_running'));
    await tester.ensureVisible(unknownRunning);
    await tester.pumpAndSettle();
    expect(
      find.byWidgetPredicate((widget) =>
          widget is Semantics &&
          widget.key == const Key('setup_observation_searxng_running') &&
          widget.properties.label == 'Running: Unknown'),
      findsOneWidget,
    );
    expect(find.text('CPU embedding model full path (.gguf)'), findsOneWidget);
    expect(find.textContaining('legacy filename label'), findsOneWidget);
  });

  testWidgets('saving paths refreshes status using full distinct paths',
      (tester) async {
    SetupPathSelectionModel? savedPaths;
    var refreshCount = 0;
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        onRefresh: () async {
          refreshCount++;
          return _status();
        },
        onSavePaths: (paths) async {
          savedPaths = paths;
          return _status(localChatReady: true);
        },
        onOpenOfficialLink: (_) {},
      ),
    ));
    await tester.pumpAndSettle();

    await tester.enterText(
      find.byKey(const Key('setup_runtime_path')),
      r'C:\runtime\llama-server.exe',
    );
    await tester.enterText(
      find.byKey(const Key('setup_inference_model_path')),
      r'C:\models\chat.gguf',
    );
    await tester.enterText(
      find.byKey(const Key('setup_embedding_model_path')),
      r'D:\embeddings\nomic.gguf',
    );
    await tester.ensureVisible(find.byKey(const Key('setup_save_paths')));
    await tester.tap(find.byKey(const Key('setup_save_paths')));
    await tester.pumpAndSettle();

    expect(savedPaths?.inferenceRuntimePath, r'C:\runtime\llama-server.exe');
    expect(savedPaths?.inferenceModelPath, r'C:\models\chat.gguf');
    expect(savedPaths?.cpuEmbeddingModelPath, r'D:\embeddings\nomic.gguf');
    expect(refreshCount, 1);
    expect(find.text('Local chat is ready'), findsOneWidget);
  });

  testWidgets(
      'managed SearXNG startup is best effort, status refresh is non-starting, and quit shuts down once',
      (tester) async {
    const windowChannel = MethodChannel('piertanova/window_control');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(windowChannel, (_) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(windowChannel, null);
      WindowService().onQuitRequested = null;
    });

    var startCalls = 0;
    var statusCalls = 0;
    var shutdownCalls = 0;
    final shutdownObserved = Completer<void>();

    final app = MaterialApp(
      home: PiertanovaOverlayContainer(
        initialMode: OverlayMode.inputBar,
        chatRepository: _SetupChatRepository(),
        settingsRepository: _SetupSettingsRepository(),
        skillsRepository: _SetupSkillsRepository(),
        setupStatusLoader: () async {
          statusCalls++;
          return _status();
        },
        managedSearxngStarter: () async {
          startCalls++;
          throw StateError('SearXNG is unavailable');
        },
        runtimeShutdown: () async {
          shutdownCalls++;
          shutdownObserved.complete();
        },
      ),
    );

    await tester.pumpWidget(app);
    await tester.pumpAndSettle();
    expect(find.byType(InputBarView), findsOneWidget);
    expect(startCalls, 1);
    expect(statusCalls, 1);

    await tester.pumpWidget(app);
    await tester.pumpAndSettle();
    expect(startCalls, 1);

    WindowService().setMode(OverlayMode.settings);
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('SETUP').last);
    await tester.tap(find.text('SETUP').last);
    await tester.pumpAndSettle();
    expect(find.byType(SetupScreen), findsOneWidget);

    await tester.ensureVisible(find.byKey(const Key('setup_retry')));
    await tester.tap(find.byKey(const Key('setup_retry')));
    await tester.pumpAndSettle();
    expect(statusCalls, 3);
    expect(startCalls, 1);

    WindowService().onQuitRequested?.call();
    await shutdownObserved.future;
    await tester.pumpAndSettle();
    expect(shutdownCalls, 1);
  });

  testWidgets('startup completion refreshes setup status without losing drafts',
      (tester) async {
    final startCompletion = Completer<void>();
    var started = false;
    var statusCalls = 0;
    final windowChannel = const MethodChannel('piertanova/window_control');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(windowChannel, (_) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(windowChannel, null);
      WindowService().onQuitRequested = null;
    });

    await tester.pumpWidget(MaterialApp(
      home: PiertanovaOverlayContainer(
        initialMode: OverlayMode.inputBar,
        chatRepository: _SetupChatRepository(),
        settingsRepository: _SetupSettingsRepository(),
        skillsRepository: _SetupSkillsRepository(),
        setupStatusLoader: () async {
          statusCalls++;
          return _status(
            localChatReady: false,
            searxngRunning: started,
            searxngReady: started,
          );
        },
        managedSearxngStarter: () async {
          await startCompletion.future;
          started = true;
        },
      ),
    ));
    await tester.pumpAndSettle();
    expect(statusCalls, 1);
    expect(
      find.byWidgetPredicate((widget) =>
          widget is Semantics &&
          widget.key == const Key('setup_observation_searxng_running') &&
          widget.properties.label == 'Running: No'),
      findsOneWidget,
    );

    const draftRuntimePath = r'C:\draft\llama-server.exe';
    await tester.enterText(
      find.byKey(const Key('setup_runtime_path')),
      draftRuntimePath,
    );
    startCompletion.complete();
    await tester.pumpAndSettle();

    expect(statusCalls, 2);
    expect(
      find.byWidgetPredicate((widget) =>
          widget is Semantics &&
          widget.key == const Key('setup_observation_searxng_running') &&
          widget.properties.label == 'Running: Yes'),
      findsOneWidget,
    );
    final runtimeField = tester.widget<TextField>(
      find.byKey(const Key('setup_runtime_path')),
    );
    expect(runtimeField.controller?.text, draftRuntimePath);
  });

  testWidgets('latest status refresh wins when reads complete out of order',
      (tester) async {
    final refreshSignal = ValueNotifier<int>(0);
    addTearDown(refreshSignal.dispose);
    final olderRead = Completer<SetupStatusModel>();
    final newerRead = Completer<SetupStatusModel>();
    var refreshCalls = 0;

    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        initialStatus: _status(searxngRunning: false, searxngReady: false),
        statusRefreshSignal: refreshSignal,
        onRefresh: () {
          refreshCalls++;
          return refreshCalls == 1 ? olderRead.future : newerRead.future;
        },
        onSavePaths: (_) async => _status(),
        onOpenOfficialLink: (_) {},
      ),
    ));

    const draftRuntimePath = r'C:\draft\llama-server.exe';
    await tester.enterText(
      find.byKey(const Key('setup_runtime_path')),
      draftRuntimePath,
    );
    await tester.ensureVisible(find.byKey(const Key('setup_retry')));
    await tester.tap(find.byKey(const Key('setup_retry')));
    await tester.pump();
    expect(refreshCalls, 1);

    refreshSignal.value++;
    await tester.pump();
    expect(refreshCalls, 2);

    newerRead.complete(_status(searxngRunning: true, searxngReady: true));
    await tester.pump();
    expect(
      find.byWidgetPredicate((widget) =>
          widget is Semantics &&
          widget.key == const Key('setup_observation_searxng_running') &&
          widget.properties.label == 'Running: Yes'),
      findsOneWidget,
    );

    olderRead.complete(_status(searxngRunning: false, searxngReady: false));
    await tester.pump();
    expect(
      find.byWidgetPredicate((widget) =>
          widget is Semantics &&
          widget.key == const Key('setup_observation_searxng_running') &&
          widget.properties.label == 'Running: Yes'),
      findsOneWidget,
    );
    final runtimeField = tester.widget<TextField>(
      find.byKey(const Key('setup_runtime_path')),
    );
    expect(runtimeField.controller?.text, draftRuntimePath);
  });

  testWidgets(
      'internet setting transitions reconcile only SearXNG and unrelated saves do not restart it',
      (tester) async {
    const windowChannel = MethodChannel('piertanova/window_control');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(windowChannel, (_) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(windowChannel, null);
      WindowService().onQuitRequested = null;
    });

    final settings = _SetupSettingsRepository();
    final reconciledPolicies = <bool>[];
    var startCalls = 0;
    var shutdownCalls = 0;
    await tester.pumpWidget(MaterialApp(
      home: PiertanovaOverlayContainer(
        initialMode: OverlayMode.settings,
        chatRepository: _SetupChatRepository(),
        settingsRepository: settings,
        skillsRepository: _SetupSkillsRepository(),
        managedSearxngStarter: () async {
          startCalls++;
        },
        managedSearxngReconciler: (internetEnabled) async {
          reconciledPolicies.add(internetEnabled);
        },
        runtimeShutdown: () async {
          shutdownCalls++;
        },
      ),
    ));
    await tester.pumpAndSettle();
    expect(startCalls, 1);

    Future<void> saveSettings(PiertanovaConfig config) async {
      final dialog = tester.widget<SettingsDialog>(find.byType(SettingsDialog));
      await dialog.onSave(config);
      await tester.pump();
    }

    await saveSettings(settings.savedConfig.copyWith(temperature: 0.6));
    expect(reconciledPolicies, isEmpty);

    await saveSettings(settings.savedConfig.copyWith(internetEnabled: false));
    expect(reconciledPolicies, [false]);

    await saveSettings(settings.savedConfig.copyWith(temperature: 0.7));
    expect(reconciledPolicies, [false]);

    await saveSettings(settings.savedConfig.copyWith(internetEnabled: true));
    expect(reconciledPolicies, [false, true]);
    expect(startCalls, 1);
    expect(shutdownCalls, 0);
  });

  testWidgets('validation and backend save errors stay visible for correction',
      (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        onRefresh: () async => _status(),
        onSavePaths: (_) async =>
            throw StateError('Selected model is not valid GGUF.'),
        onOpenOfficialLink: (_) {},
      ),
    ));
    await tester.pumpAndSettle();

    await tester.enterText(find.byKey(const Key('setup_runtime_path')), '');
    await tester.enterText(
        find.byKey(const Key('setup_inference_model_path')), '');
    await tester.enterText(
        find.byKey(const Key('setup_embedding_model_path')), '');
    await tester.ensureVisible(find.byKey(const Key('setup_save_paths')));
    await tester.tap(find.byKey(const Key('setup_save_paths')));
    await tester.pump();
    expect(find.text('Enter all three full file paths before saving.'),
        findsOneWidget);

    await tester.enterText(
      find.byKey(const Key('setup_runtime_path')),
      r'C:\runtime\llama-server.exe',
    );
    await tester.enterText(
      find.byKey(const Key('setup_inference_model_path')),
      r'C:\models\chat.gguf',
    );
    await tester.enterText(
      find.byKey(const Key('setup_embedding_model_path')),
      r'D:\embeddings\nomic.gguf',
    );
    await tester.ensureVisible(find.byKey(const Key('setup_save_paths')));
    await tester.tap(find.byKey(const Key('setup_save_paths')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Selected model is not valid GGUF.'),
        findsOneWidget);
    expect(find.byKey(const Key('setup_embedding_model_path')), findsOneWidget);
  });

  testWidgets('preselected model download shows progress and cancellation',
      (tester) async {
    String? startedPreset;
    int? canceledOperation;
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        initialStatus: _status(),
        onRefresh: () async => _status(),
        onSavePaths: (_) async => _status(),
        onOpenOfficialLink: (_) {},
        onListModelPresets: () async => _modelPresets,
        onStartModelDownload: (presetId) async {
          startedPreset = presetId;
          return _downloadStatus(
            phase: SetupModelDownloadPhase.downloading,
            receivedBytes: 512,
            totalBytes: 1024,
          );
        },
        onPollModelDownload: (_) async => _downloadStatus(
          phase: SetupModelDownloadPhase.downloading,
          receivedBytes: 768,
          totalBytes: 1024,
        ),
        onCancelModelDownload: (operationId) async {
          canceledOperation = operationId;
          return _downloadStatus(phase: SetupModelDownloadPhase.canceled);
        },
      ),
    ));
    await tester.pumpAndSettle();

    expect(find.text('Gemma 4 E2B QAT'), findsOneWidget);
    expect(find.text('Nomic Embed v2 Q4_K_M'), findsOneWidget);
    final download =
        find.byKey(const Key('setup_download_nomic_embed_v2_q4_k_m'));
    await tester.ensureVisible(download);
    await tester.tap(download);
    await tester.pump();
    await tester.pump();

    expect(startedPreset, 'nomic_embed_v2_q4_k_m');
    expect(find.text('Downloaded 512 B of 1 KB'), findsOneWidget);
    expect(find.text('Cancel download'), findsOneWidget);
    final cancel = find.byKey(const Key('setup_cancel_download'));
    await tester.ensureVisible(cancel);
    await tester.tap(cancel);
    await tester.pump();
    await tester.pumpAndSettle();

    expect(canceledOperation, 17);
    expect(find.text('Download canceled.'), findsOneWidget);
    expect(
      tester
          .widget<TextField>(
              find.byKey(const Key('setup_embedding_model_path')))
          .controller
          ?.text,
      r'D:\embeddings\nomic.gguf',
    );
  });

  testWidgets('verified model completion selects path and refreshes status',
      (tester) async {
    var refreshes = 0;
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        initialStatus: _status(),
        onRefresh: () async {
          refreshes++;
          return _status();
        },
        onSavePaths: (_) async => _status(),
        onOpenOfficialLink: (_) {},
        onListModelPresets: () async => _modelPresets,
        onStartModelDownload: (_) async => _downloadStatus(
          phase: SetupModelDownloadPhase.completed,
          receivedBytes: 1024,
          totalBytes: 1024,
          selectedPath: r'C:\models\nomic-verified.gguf',
          presetId: 'nomic_embed_v2_q4_k_m',
        ),
        onPollModelDownload: (_) async =>
            throw StateError('completed operations are not polled'),
        onCancelModelDownload: (_) async =>
            throw StateError('completed operations cannot be canceled'),
      ),
    ));
    await tester.pumpAndSettle();

    final download =
        find.byKey(const Key('setup_download_nomic_embed_v2_q4_k_m'));
    await tester.ensureVisible(download);
    await tester.tap(download);
    await tester.pumpAndSettle();

    expect(refreshes, 1);
    expect(find.text('Verified and selected.'), findsOneWidget);
    expect(
      tester
          .widget<TextField>(
              find.byKey(const Key('setup_embedding_model_path')))
          .controller
          ?.text,
      r'C:\models\nomic-verified.gguf',
    );
  });

  testWidgets('checksum failure remains visible and does not select a path',
      (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        initialStatus: _status(),
        onRefresh: () async => _status(),
        onSavePaths: (_) async => _status(),
        onOpenOfficialLink: (_) {},
        onListModelPresets: () async => _modelPresets,
        onStartModelDownload: (_) async => _downloadStatus(
          phase: SetupModelDownloadPhase.failed,
          receivedBytes: 1024,
          totalBytes: 1024,
          detail: 'Checksum verification failed.',
          presetId: 'nomic_embed_v2_q4_k_m',
        ),
        onPollModelDownload: (_) async =>
            throw StateError('failed operations are not polled'),
        onCancelModelDownload: (_) async =>
            throw StateError('failed operations cannot be canceled'),
      ),
    ));
    await tester.pumpAndSettle();

    final download =
        find.byKey(const Key('setup_download_nomic_embed_v2_q4_k_m'));
    await tester.ensureVisible(download);
    await tester.tap(download);
    await tester.pumpAndSettle();

    expect(find.text('Download failed: Checksum verification failed.'),
        findsOneWidget);
    expect(
      tester
          .widget<TextField>(
              find.byKey(const Key('setup_embedding_model_path')))
          .controller
          ?.text,
      r'D:\embeddings\nomic.gguf',
    );
  });

  testWidgets('official setup link invokes the external link action',
      (tester) async {
    Uri? opened;
    await tester.pumpWidget(MaterialApp(
      home: SetupScreen(
        onRefresh: () async => _status(),
        onSavePaths: (_) async => _status(),
        onOpenOfficialLink: (uri) => opened = uri,
      ),
    ));
    await tester.pumpAndSettle();

    final link = find.text('SearXNG Windows installation');
    await tester.ensureVisible(link);
    await tester.tap(link);
    expect(opened?.host, 'docs.searxng.org');
    expect(opened?.path, '/admin/installation.html');
  });

  testWidgets('startup setup error can retry, save paths, and enter local chat',
      (tester) async {
    final windowChannel = const MethodChannel('piertanova/window_control');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(windowChannel, (_) async => null);
    addTearDown(() {
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(windowChannel, null);
    });

    var statusCalls = 0;
    SetupPathSelectionModel? savedPaths;
    await tester.pumpWidget(MaterialApp(
      home: PiertanovaOverlayContainer(
        chatRepository: _SetupChatRepository(),
        settingsRepository: _SetupSettingsRepository(),
        skillsRepository: _SetupSkillsRepository(),
        setupStatusLoader: () async {
          statusCalls++;
          if (statusCalls == 1) throw StateError('Rust setup status failed');
          return _status(localChatReady: false);
        },
        setupPathsSaver: (paths) async {
          savedPaths = paths;
          return _status(localChatReady: true);
        },
      ),
    ));
    await tester.pumpAndSettle();

    expect(find.text('Setup status is unavailable'), findsOneWidget);
    await tester.tap(find.text('Retry status check'));
    await tester.pumpAndSettle();
    expect(statusCalls, 2);
    expect(find.text('Local chat needs setup'), findsOneWidget);

    await tester.enterText(
      find.byKey(const Key('setup_runtime_path')),
      r'C:\runtime\llama-server.exe',
    );
    await tester.enterText(
      find.byKey(const Key('setup_inference_model_path')),
      r'C:\models\chat.gguf',
    );
    await tester.enterText(
      find.byKey(const Key('setup_embedding_model_path')),
      r'D:\embeddings\nomic.gguf',
    );
    await tester.ensureVisible(find.byKey(const Key('setup_save_paths')));
    await tester.tap(find.byKey(const Key('setup_save_paths')));
    await tester.pumpAndSettle();

    expect(savedPaths?.inferenceRuntimePath, r'C:\runtime\llama-server.exe');
    expect(savedPaths?.inferenceModelPath, r'C:\models\chat.gguf');
    expect(savedPaths?.cpuEmbeddingModelPath, r'D:\embeddings\nomic.gguf');
    expect(find.byType(SetupScreen), findsNothing);
    expect(find.byType(InputBarView), findsOneWidget);
  });

  test('setup link policy accepts only the displayed official HTTPS targets',
      () {
    expect(
      isOfficialSetupLink(
        Uri.parse('https://github.com/ggml-org/llama.cpp/releases'),
      ),
      isTrue,
    );
    expect(
      isOfficialSetupLink(
        Uri.parse(
          'https://huggingface.co/nomic-ai/nomic-embed-text-v2-moe-GGUF',
        ),
      ),
      isTrue,
    );
    expect(
      isOfficialSetupLink(
        Uri.parse('https://docs.searxng.org/admin/installation.html'),
      ),
      isTrue,
    );
    expect(
      isOfficialSetupLink(
        Uri.parse(
          'https://ts.sdk.modelcontextprotocol.io/v2/get-started/first-server',
        ),
      ),
      isTrue,
    );
    expect(
      isOfficialSetupLink(
        Uri.parse('https://github.com.evil/ggml-org/llama.cpp/releases'),
      ),
      isFalse,
    );
    expect(
      isOfficialSetupLink(
        Uri.parse('http://github.com/ggml-org/llama.cpp/releases'),
      ),
      isFalse,
    );
    expect(
      isOfficialSetupLink(
        Uri.parse('https://github.com/ggml-org/llama.cpp/releases?next=evil'),
      ),
      isFalse,
    );
  });
}

class _SetupChatRepository extends ChatRepository {
  static const _session = SessionRecord(
    id: 'setup-session',
    title: 'Setup conversation',
    createdAt: 1,
    updatedAt: 1,
  );

  @override
  Future<List<SessionRecord>> listSessions() async => const [_session];

  @override
  Future<SessionRecord> createSession([String? title]) async => SessionRecord(
        id: _session.id,
        title: title ?? _session.title,
        createdAt: _session.createdAt,
        updatedAt: _session.updatedAt,
      );

  @override
  Future<ContextStats> getContextStats() async => const ContextStats(
        sessionId: 'setup-session',
        sessionTitle: 'Setup conversation',
        isSummarizing: false,
        totalContext: 4096,
        generationReserve: 256,
        totalBranchMessages: 0,
        assembledTokens: 0,
        injectedMemoryChunks: 0,
        summaryCount: 0,
      );
}

class _SetupSettingsRepository extends SettingsRepository {
  PiertanovaConfig savedConfig = const PiertanovaConfig();
  bool registeredAutostart = false;

  @override
  PiertanovaConfig getConfig() => savedConfig;

  @override
  Future<void> saveConfig(PiertanovaConfig candidate) async {
    savedConfig = candidate;
  }

  @override
  Future<void> setAutostartRegistration({
    required bool enabled,
    required bool startMinimized,
  }) async {
    registeredAutostart = enabled;
  }

  @override
  Future<bool> isAutostartEnabled() async => registeredAutostart;

  @override
  Future<HardwareProfile> getHardwareProfile() async => const HardwareProfile(
        gpuName: 'GPU telemetry unavailable',
        vramTotalMb: 0,
        modelWeightMb: 0,
        safeContextSteps: [],
        safeLimit: 0,
        defaultContext: 0,
      );

  @override
  Future<SystemStatus> getSystemStatus() async => const SystemStatus(
        isModelLoaded: false,
        activeStreamsCount: 0,
        vramAllocatedMb: null,
        contextTokensUsed: 0,
        isSummarizing: false,
        safeLimitTokens: 4096,
      );

  @override
  Future<VramSnapshotModel> getVramSnapshot() async =>
      const VramSnapshotModel();

  @override
  RuntimeConfigStatusModel getRuntimeConfigStatus() => RuntimeConfigStatusModel(
        activeRevision: 0,
        savedRevision: 0,
        activeDataDir: 'data',
        savedDataDir: 'data',
        activeEmbeddingModelFile: 'embed.gguf',
        savedEmbeddingModelFile: 'embed.gguf',
        activeChunkSizeChars: 1000,
        savedChunkSizeChars: 1000,
        activeChunkOverlapChars: 100,
        savedChunkOverlapChars: 100,
        activeInternetEnabled: savedConfig.internetEnabled,
        savedInternetEnabled: savedConfig.internetEnabled,
        activeTrustWeight: 0.35,
        savedTrustWeight: 0.35,
        replacementPending: false,
        restartRequired: false,
      );

  @override
  Future<List<ScheduledTaskModel>> getActiveAgentTasks() async => const [];
}

class _SetupSkillsRepository extends SkillsRepository {
  @override
  Future<List<SkillManifest>> scanSkills() async => const [];
}

const _modelPresets = [
  SetupModelPreset(
    id: 'gemma4_e2b_q4_k_xl',
    label: 'Gemma 4 E2B QAT',
    purpose: SetupModelPurpose.inference,
    filename: 'gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf',
    expectedBytes: 2800000000,
    sha256: 'gemma-test-digest',
    installed: false,
    installedPath: null,
    selected: true,
    selectedPath: r'C:\models\chat.gguf',
  ),
  SetupModelPreset(
    id: 'nomic_embed_v2_q4_k_m',
    label: 'Nomic Embed v2 Q4_K_M',
    purpose: SetupModelPurpose.embedding,
    filename: 'nomic-embed-text-v2-moe.Q4_K_M.gguf',
    expectedBytes: 1200000000,
    sha256: 'nomic-test-digest',
    installed: false,
    installedPath: null,
    selected: false,
    selectedPath: null,
  ),
];

SetupModelDownloadStatus _downloadStatus({
  String presetId = 'nomic_embed_v2_q4_k_m',
  SetupModelDownloadPhase phase = SetupModelDownloadPhase.starting,
  int receivedBytes = 0,
  int? totalBytes = 1024,
  String? selectedPath,
  String? detail,
}) =>
    SetupModelDownloadStatus(
      operationId: 17,
      presetId: presetId,
      phase: phase,
      receivedBytes: receivedBytes,
      totalBytes: totalBytes,
      selectedPath: selectedPath,
      detail: detail,
    );

SetupStatusModel _status({
  bool localChatReady = true,
  bool? searxngRunning,
  bool? searxngReady,
}) {
  SetupDependencyModel dependency(
    String id,
    String label,
    SetupDependencyState state, {
    bool configured = true,
    String? path,
    bool? installed,
    bool? running,
    bool? ready,
    bool optional = false,
    String? detail,
  }) =>
      SetupDependencyModel(
        id: id,
        label: label,
        state: state,
        configured: configured,
        configuredPath: path,
        installed: installed,
        running: running,
        ready: ready,
        optional: optional,
        detail: detail,
      );

  return SetupStatusModel(
    offlineMode: true,
    localChatReady: localChatReady,
    ragDependenciesReady: false,
    inferenceRuntime: dependency(
      'inference_runtime',
      'llama-server executable',
      SetupDependencyState.installed,
      path: r'C:\runtime\llama-server.exe',
      installed: true,
      running: false,
      ready: false,
    ),
    inferenceModel: dependency(
      'inference_model',
      'Inference model file',
      SetupDependencyState.installed,
      path: r'C:\models\chat.gguf',
      installed: true,
      running: null,
      ready: true,
    ),
    cpuEmbeddingModel: dependency(
      'cpu_embedding_model',
      'CPU embedding model file',
      SetupDependencyState.missing,
      path: r'D:\embeddings\nomic.gguf',
      installed: false,
      running: null,
      ready: false,
      optional: true,
      detail: 'Choose a full path to enable retrieval.',
    ),
    cpuEmbeddingBackend: dependency(
      'cpu_embedding_backend',
      'CPU embedding backend',
      SetupDependencyState.stopped,
      installed: true,
      running: false,
      ready: false,
      optional: true,
    ),
    searxng: dependency(
      'searxng',
      'Optional SearXNG search',
      searxngRunning == null
          ? SetupDependencyState.blockedOffline
          : searxngRunning
              ? SetupDependencyState.running
              : SetupDependencyState.stopped,
      optional: true,
      running: searxngRunning,
      ready: searxngReady,
    ),
    mcpConfig: dependency(
      'mcp_config',
      'Optional MCP configuration',
      SetupDependencyState.notConfigured,
      configured: false,
      optional: true,
      running: null,
      ready: null,
    ),
    mcpPrograms: const [],
  );
}
