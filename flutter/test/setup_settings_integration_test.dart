import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/setup_status_model.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/ui/features/settings/views/settings_dialog.dart';
import 'package:piertanova/ui/features/setup/views/setup_screen.dart';

void main() {
  testWidgets('settings setup tab keeps an unsaved settings draft intact',
      (tester) async {
    tester.view.physicalSize = const Size(1400, 1000);
    tester.view.devicePixelRatio = 1;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    final settings = _SetupSettingsRepository();
    PiertanovaConfig? submitted;
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: Center(
          child: SizedBox(
            width: 820,
            height: 680,
            child: SettingsDialog(
              config: const PiertanovaConfig(),
              hardwareProfile: _hardwareProfile,
              settingsRepository: settings,
              taskActions: _EmptyTaskActions(),
              isOverlay: true,
              onSave: (config) async => submitted = config,
              onClose: () {},
              setupTab: SetupScreen(
                onRefresh: () async => _setupStatus,
                onSavePaths: (_) async => _setupStatus,
                onOpenOfficialLink: (_) {},
              ),
            ),
          ),
        ),
      ),
    ));
    await tester.pumpAndSettle();

    await tester.tap(find.text('Balanced'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Deep').last);
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('SETUP'));
    await tester.tap(find.text('SETUP'));
    await tester.pumpAndSettle();

    expect(find.byType(SetupScreen), findsOneWidget);
    expect(find.text('Local chat is ready'), findsOneWidget);

    await tester.ensureVisible(find.text('GENERAL'));
    await tester.tap(find.text('GENERAL'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Save & Apply'));
    await tester.pumpAndSettle();

    expect(submitted?.thinkingLevel, 3);
  });
}

const _hardwareProfile = HardwareProfile(
  gpuName: 'GPU telemetry unavailable',
  vramTotalMb: 0,
  modelWeightMb: 0,
  safeContextSteps: [],
  safeLimit: 0,
  defaultContext: 0,
);

const _setupStatus = SetupStatusModel(
  offlineMode: true,
  localChatReady: true,
  ragDependenciesReady: false,
  inferenceRuntime: SetupDependencyModel(
    id: 'inference_runtime',
    label: 'llama-server executable',
    state: SetupDependencyState.installed,
    configured: true,
    configuredPath: r'C:\runtime\llama-server.exe',
    installed: true,
    running: false,
    ready: false,
    optional: false,
    detail: null,
  ),
  inferenceModel: SetupDependencyModel(
    id: 'inference_model',
    label: 'Inference model file',
    state: SetupDependencyState.installed,
    configured: true,
    configuredPath: r'C:\models\chat.gguf',
    installed: true,
    running: null,
    ready: true,
    optional: false,
    detail: null,
  ),
  cpuEmbeddingModel: SetupDependencyModel(
    id: 'cpu_embedding_model',
    label: 'CPU embedding model file',
    state: SetupDependencyState.missing,
    configured: false,
    configuredPath: null,
    installed: false,
    running: null,
    ready: false,
    optional: true,
    detail: null,
  ),
  cpuEmbeddingBackend: SetupDependencyModel(
    id: 'cpu_embedding_backend',
    label: 'CPU embedding backend',
    state: SetupDependencyState.unknown,
    configured: false,
    configuredPath: null,
    installed: null,
    running: null,
    ready: null,
    optional: true,
    detail: null,
  ),
  searxng: SetupDependencyModel(
    id: 'searxng',
    label: 'Optional SearXNG search',
    state: SetupDependencyState.blockedOffline,
    configured: true,
    configuredPath: 'http://127.0.0.1:8888',
    installed: null,
    running: null,
    ready: null,
    optional: true,
    detail: null,
  ),
  mcpConfig: SetupDependencyModel(
    id: 'mcp_config',
    label: 'Optional MCP configuration',
    state: SetupDependencyState.notConfigured,
    configured: false,
    configuredPath: null,
    installed: null,
    running: null,
    ready: null,
    optional: true,
    detail: null,
  ),
  mcpPrograms: [],
);

class _SetupSettingsRepository extends SettingsRepository {
  @override
  PiertanovaConfig getConfig() => const PiertanovaConfig();

  @override
  Future<void> saveConfig(PiertanovaConfig config) async {}

  @override
  RuntimeConfigStatusModel getRuntimeConfigStatus() =>
      const RuntimeConfigStatusModel(
        activeRevision: 0,
        savedRevision: 0,
        activeDataDir: 'data',
        savedDataDir: 'data',
        activeEmbeddingModelFile: 'embedding.gguf',
        savedEmbeddingModelFile: 'embedding.gguf',
        activeChunkSizeChars: 1200,
        savedChunkSizeChars: 1200,
        activeChunkOverlapChars: 120,
        savedChunkOverlapChars: 120,
        activeInternetEnabled: false,
        savedInternetEnabled: false,
        activeTrustWeight: 0.5,
        savedTrustWeight: 0.5,
        replacementPending: false,
        restartRequired: false,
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
      const VramSnapshotModel(available: false);

  @override
  Future<bool> isAutostartEnabled() async => false;
}

class _EmptyTaskActions implements ScheduledTaskActions {
  @override
  Future<bool> cancelScheduledTask(String taskId) async => false;

  @override
  Future<List<ScheduledTaskModel>> listScheduledTasks() async => const [];

  @override
  Future<bool> setScheduledTaskEnabled(String taskId, bool enabled) async =>
      false;
}
