import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:path/path.dart' as p;
import 'package:piertanova/bridge/generated/bridge.dart' as rust_bridge;
import 'package:piertanova/bridge/generated/frb_generated.dart';

import '../models/config_model.dart';
import '../models/engine_setup_model.dart';
import '../models/hardware_model.dart';
import '../models/knowledge_embedding_status_model.dart';
import '../models/knowledge_ingestion_stats_model.dart';
import '../models/knowledge_search_result_model.dart';
import '../models/memory_candidate_attempt_model.dart';
import '../models/memory_record_model.dart';
import '../models/scheduled_task_run_model.dart';
import '../models/session_model.dart';
import '../models/source_evidence_model.dart';
import '../models/skill_catalog_snapshot_model.dart';
import '../models/skill_model.dart';
import '../models/setup_status_model.dart';
import '../models/storage_stats_model.dart';
import '../models/stream_event.dart';
import '../models/trust_domain_model.dart';

/// Thin compatibility adapter over the generated Flutter-Rust API.
///
/// Rust owns application state, persistence, inference, tools, search, RAG,
/// scheduling, trust, skills, hardware, and exports. This class only loads the
/// native library, forwards calls, and converts stable JSON DTOs into Flutter
/// presentation models.
class RustBridgeService {
  static final RustBridgeService _instance = RustBridgeService._internal();
  factory RustBridgeService() => _instance;
  RustBridgeService._internal();

  bool _rustInitialized = false;
  int? _activeRustStreamId;

  bool get isInitialized => _rustInitialized;
  int? get activeStreamId => _activeRustStreamId;

  Future<void> initialize() async {
    if (_rustInitialized) return;
    // Flutter unit/widget tests must inject or use the UI-only test harness;
    // they must never silently activate a Dart implementation of the app.
    if (Platform.environment.containsKey('FLUTTER_TEST')) return;

    final executableDir = File(Platform.resolvedExecutable).parent.path;
    final candidates = [
      p.join(executableDir, 'piertanova_api.dll'),
      p.join(Directory.current.path, 'rust', 'target', 'release',
          'piertanova_api.dll'),
      p.join(Directory.current.path, 'rust', 'target', 'debug',
          'piertanova_api.dll'),
      p.join(Directory.current.path, '..', 'rust', 'target', 'release',
          'piertanova_api.dll'),
    ];
    final dllPath = candidates
        .map(File.new)
        .firstWhere((file) => file.existsSync(), orElse: () => File(''));
    if (dllPath.path.isEmpty) {
      throw StateError(
          'piertanova_api.dll was not found. Build the Rust API before starting the GUI.');
    }

    await RustLib.init(externalLibrary: ExternalLibrary.open(dllPath.path));
    _rustInitialized = true;
  }

  void _requireRust() {
    if (!_rustInitialized) {
      throw StateError(
          'Rust bridge is not initialized. Initialize the native Rust API or inject a test repository.');
    }
  }

  Map<String, dynamic> _decodeObject(String json) =>
      Map<String, dynamic>.from(jsonDecode(json) as Map);

  List<dynamic> _decodeList(String json) => jsonDecode(json) as List<dynamic>;

  int _decodeBackupOperationId(String json) {
    final value = jsonDecode(json);
    if (value is! int || value <= 0) {
      throw const FormatException('Invalid backup operation ID from Rust.');
    }
    return value;
  }

  PiertanovaConfig _configFromBridge(rust_bridge.BridgeConfig value) {
    return PiertanovaConfig(
      modelPath: value.modelPath,
      modelFile: value.modelFile,
      serverHost: value.serverHost,
      serverPort: value.serverPort,
      contextLength: value.contextLength,
      activeVramBudgetMb: value.activeVramBudgetMb,
      temperature: value.temperature,
      systemPrompt: value.systemPrompt,
      maxTokens: value.maxTokens,
      explicitMemoryTokenCap: value.explicitMemoryTokenCap,
      conversationMemoryLearningEnabled:
          value.conversationMemoryLearningEnabled,
      disableThinking: value.disableThinking,
      thinkingLevel: value.thinkingLevel,
      internetEnabled: value.internetEnabled,
      debugMode: value.debugMode,
      trustWeight: value.trustWeight,
      requireToolConfirmation: value.requireToolConfirmation,
      safeMode: value.safeMode,
      allowExperimentalOverride: value.allowExperimentalOverride,
      startWithWindows: value.startWithWindows,
      latchPosition: value.latchPosition,
      hotkeySummon: value.hotkeySummon,
      hotkeyDock: value.hotkeyDock,
      daemon: DaemonSettings(
        autoSleepEnabled: value.autoSleepEnabled,
        sleepInactivityMinutes: value.sleepInactivityMinutes,
        heavyLoadSleepEnabled: value.heavyLoadSleepEnabled,
        heavyLoadVramThresholdMb: value.heavyLoadVramThresholdMb,
        vramRetryDelayMinutes: value.scheduledTaskVramRetryMinutes,
        autostartOnBoot: value.startWithWindows,
        startMinimized: value.startMinimized,
      ),
    );
  }

  rust_bridge.BridgeConfig _bridgeFromConfig(PiertanovaConfig config) {
    final current = rust_bridge.getBridgeConfig();
    return rust_bridge.BridgeConfig(
      modelPath: config.modelPath,
      modelFile: config.modelFile,
      serverPath: current.serverPath,
      serverHost: config.serverHost,
      serverPort: config.serverPort,
      gpuLayers: current.gpuLayers,
      disableThinking: config.disableThinking,
      contextLength: config.contextLength,
      activeVramBudgetMb: config.activeVramBudgetMb,
      temperature: config.temperature,
      systemPrompt: config.systemPrompt,
      dataDir: current.dataDir,
      maxTokens: config.maxTokens,
      explicitMemoryTokenCap: config.explicitMemoryTokenCap,
      conversationMemoryLearningEnabled:
          config.conversationMemoryLearningEnabled,
      maxToolTurns: current.maxToolTurns,
      requireToolConfirmation: config.requireToolConfirmation,
      safeMode: config.safeMode,
      ragEnabled: current.ragEnabled,
      internetEnabled: config.internetEnabled,
      debugMode: config.debugMode,
      trustWeight: config.trustWeight,
      embeddingServerPort: current.embeddingServerPort,
      embeddingModelFile: current.embeddingModelFile,
      chunkSizeChars: current.chunkSizeChars,
      chunkOverlapChars: current.chunkOverlapChars,
      scheduledTaskVramRetryMinutes: config.daemon.vramRetryDelayMinutes,
      thinkingLevel: config.thinkingLevel,
      allowExperimentalOverride: config.allowExperimentalOverride,
      latchPosition: config.latchPosition,
      hotkeySummon: config.hotkeySummon,
      hotkeyDock: config.hotkeyDock,
      autoSleepEnabled: config.daemon.autoSleepEnabled,
      sleepInactivityMinutes: config.daemon.sleepInactivityMinutes,
      heavyLoadSleepEnabled: config.daemon.heavyLoadSleepEnabled,
      heavyLoadVramThresholdMb: config.daemon.heavyLoadVramThresholdMb,
      startWithWindows: config.startWithWindows,
      startMinimized: config.daemon.startMinimized,
    );
  }

  PiertanovaConfig getConfig() {
    _requireRust();
    return _configFromBridge(rust_bridge.getBridgeConfig());
  }

  Future<void> saveConfig(PiertanovaConfig config) async {
    _requireRust();
    final previousConfig = getConfig();
    await rust_bridge.saveBridgeConfig(config: _bridgeFromConfig(config));

    // llama-server reads the model path only when it starts. A model change
    // therefore has to unload the current server before the next prompt so
    // the selected model is the one that actually gets loaded.
    final modelChanged = previousConfig.modelPath != config.modelPath ||
        previousConfig.modelFile != config.modelFile;
    if (modelChanged) {
      final status = await getSystemStatus();
      if (status.isModelLoaded) {
        await triggerSleep();
      }
    }
  }

  Future<rust_bridge.BridgeSearxngStatus> startSearxng() async {
    _requireRust();
    return rust_bridge.startBridgeSearxng();
  }

  Future<rust_bridge.BridgeSearxngStatus> reconcileSearxng() async {
    _requireRust();
    return rust_bridge.reconcileBridgeSearxng();
  }

  Future<rust_bridge.BridgeSearxngStatus> getSearxngStatus() async {
    _requireRust();
    return rust_bridge.getBridgeSearxngStatus();
  }

  Future<SetupStatusModel> getSetupStatus() async {
    _requireRust();
    final json = await rust_bridge.getBridgeSetupStatusJson();
    return SetupStatusModel.fromJson(_decodeObject(json));
  }

  Future<SetupStatusModel> saveSetupPaths(
      SetupPathSelectionModel selection) async {
    _requireRust();
    final json = await rust_bridge.saveBridgeSetupPathsJson(
      selectionJson: jsonEncode(selection.toJson()),
    );
    return SetupStatusModel.fromJson(_decodeObject(json));
  }

  Future<EngineSetup> getEngineSetup() async {
    _requireRust();
    return EngineSetup.fromJson(
        _decodeObject(rust_bridge.getBridgeEngineSetupJson()));
  }

  Future<List<EngineCompatibilityIssue>> checkEngineSelection(
      EngineSelection selection) async {
    _requireRust();
    final json = rust_bridge.checkBridgeEngineSelectionJson(
      selectionJson: jsonEncode(selection.toJson()),
    );
    return _decodeList(json)
        .map((item) => EngineCompatibilityIssue.fromJson(
            Map<String, dynamic>.from(item as Map)))
        .toList(growable: false);
  }

  Future<EngineSaveResult> saveEngineSelection(
      EngineSelection selection) async {
    _requireRust();
    final json = rust_bridge.saveBridgeEngineSelectionJson(
      selectionJson: jsonEncode(selection.toJson()),
    );
    return EngineSaveResult.fromJson(_decodeObject(json));
  }

  Future<EngineInstallStatus> startEngineInstall(String engine) async {
    _requireRust();
    final json = await rust_bridge.startBridgeEngineInstallJson(engine: engine);
    return EngineInstallStatus.fromJson(_decodeObject(json));
  }

  Future<EngineInstallStatus> getEngineInstallStatus(int operationId) async {
    _requireRust();
    final json =
        rust_bridge.getBridgeEngineInstallStatusJson(operationId: operationId);
    return EngineInstallStatus.fromJson(_decodeObject(json));
  }

  Future<EngineInstallStatus> cancelEngineInstall(int operationId) async {
    _requireRust();
    final json =
        rust_bridge.cancelBridgeEngineInstallJson(operationId: operationId);
    return EngineInstallStatus.fromJson(_decodeObject(json));
  }

  Future<List<SetupModelPreset>> listModelPresets() async {
    _requireRust();
    final json = rust_bridge.listBridgeModelPresetsJson();
    return _decodeList(json)
        .map((item) =>
            SetupModelPreset.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList(growable: false);
  }

  Future<SetupModelDownloadStatus> startModelDownload(String presetId) async {
    _requireRust();
    final json = await rust_bridge.startBridgeModelDownloadJson(
      presetId: presetId,
    );
    return SetupModelDownloadStatus.fromJson(_decodeObject(json));
  }

  Future<SetupModelDownloadStatus> getModelDownloadStatus(
      int operationId) async {
    _requireRust();
    final json = rust_bridge.getBridgeModelDownloadStatusJson(
      operationId: operationId,
    );
    return SetupModelDownloadStatus.fromJson(_decodeObject(json));
  }

  Future<SetupModelDownloadStatus> cancelModelDownload(int operationId) async {
    _requireRust();
    final json = rust_bridge.cancelBridgeModelDownloadJson(
      operationId: operationId,
    );
    return SetupModelDownloadStatus.fromJson(_decodeObject(json));
  }

  Future<HardwareProfile> getHardwareProfile() async {
    _requireRust();
    return HardwareProfile.fromJson(
        _decodeObject(rust_bridge.getBridgeHardwareProfileJson()));
  }

  Future<SystemStatus> getSystemStatus() async {
    _requireRust();
    final status = await rust_bridge.getBridgeSystemStatus();
    return SystemStatus(
      isModelLoaded: status.isModelLoaded,
      activeStreamsCount: status.activeStreamsCount,
      vramAllocatedMb: status.vramAllocatedMb,
      contextTokensUsed: status.contextTokensUsed,
      isSummarizing: status.isSummarizing,
      safeLimitTokens: status.safeLimitTokens,
      isSleeping: status.isSleeping,
      lifecycleState: status.lifecycleState,
      lifecycleError: status.lifecycleError,
      activeInferenceLeases: status.activeInferenceLeases,
      storageError: status.storageError,
    );
  }

  RuntimeConfigStatusModel getRuntimeConfigStatus() {
    _requireRust();
    return RuntimeConfigStatusModel.fromJson(
      _decodeObject(rust_bridge.getBridgeRuntimeConfigStatusJson()),
    );
  }

  Future<VramSnapshotModel> getVramSnapshot() async {
    _requireRust();
    final snapshot = rust_bridge.getBridgeVramSnapshot();
    return VramSnapshotModel(
      available: snapshot.available,
      errorMessage: snapshot.errorMessage,
      totalMb: snapshot.totalMb,
      usedMb: snapshot.usedMb,
      freeMb: snapshot.freeMb,
      externalUsedMb: snapshot.externalUsedMb,
      llamaServerUsedMb: snapshot.llamaServerUsedMb,
      gpuUtilizationPct: snapshot.gpuUtilizationPct,
      sampledAtUnixMs: snapshot.sampledAtUnixMs,
    );
  }

  Future<int> triggerSleep() async {
    _requireRust();
    return rust_bridge.triggerBridgeSleep();
  }

  Future<int> triggerWake() async {
    _requireRust();
    return rust_bridge.triggerBridgeWake();
  }

  Future<void> shutdownRuntime() async {
    _requireRust();
    await rust_bridge.shutdownBridgeRuntime();
  }

  Future<void> setAutostart(
      {required bool enabled, required bool startMinimized}) async {
    _requireRust();
    rust_bridge.setBridgeAutostart(
        enabled: enabled, startMinimized: startMinimized);
    final config = getConfig();
    await saveConfig(config.copyWith(
      startWithWindows: enabled,
      daemon: config.daemon.copyWith(
        autostartOnBoot: enabled,
        startMinimized: startMinimized,
      ),
    ));
  }

  Future<void> setAutostartRegistration(
      {required bool enabled, required bool startMinimized}) async {
    _requireRust();
    rust_bridge.setBridgeAutostart(
        enabled: enabled, startMinimized: startMinimized);
  }

  Future<bool> isAutostartEnabled() async {
    _requireRust();
    return rust_bridge.getBridgeAutostart();
  }

  Future<List<ScheduledTaskModel>> listScheduledTasks(
      {bool enabledOnly = false}) async {
    _requireRust();
    return _decodeList(
            rust_bridge.listBridgeScheduledTasksJson(enabledOnly: enabledOnly))
        .map((item) =>
            ScheduledTaskModel.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<List<ScheduledTaskModel>> getActiveAgentTasks() async {
    _requireRust();
    return _decodeList(rust_bridge.getBridgeActiveAgentTasksJson())
        .map((item) =>
            ScheduledTaskModel.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<String> scheduleTask({
    required String taskType,
    required String scheduleType,
    required String scheduleExpr,
    required String payload,
    required String description,
  }) async {
    _requireRust();
    return rust_bridge.scheduleBridgeTask(
      taskType: taskType,
      scheduleType: scheduleType,
      scheduleExpr: scheduleExpr,
      payload: payload,
      description: description,
    );
  }

  Future<bool> cancelScheduledTask(String taskId) async {
    _requireRust();
    return rust_bridge.cancelBridgeScheduledTask(taskId: taskId);
  }

  Future<bool> setScheduledTaskEnabled(String taskId, bool enabled) async {
    _requireRust();
    return rust_bridge.setBridgeScheduledTaskEnabled(
        taskId: taskId, enabled: enabled);
  }

  Future<List<ScheduledTaskRunModel>> listScheduledTaskRunHistory(
      String taskId) async {
    _requireRust();
    if (taskId.trim().isEmpty) {
      throw ArgumentError.value(taskId, 'taskId', 'must not be empty');
    }
    return _decodeList(
            rust_bridge.listBridgeScheduledTaskRunsJson(taskId: taskId))
        .map((item) => ScheduledTaskRunModel.fromJson(
            Map<String, dynamic>.from(item as Map)))
        .toList(growable: false);
  }

  Future<KnowledgeEmbeddingStatusModel> getKnowledgeEmbeddingStatus() async {
    _requireRust();
    final json = await rust_bridge.getBridgeEmbeddingStatusJson();
    return KnowledgeEmbeddingStatusModel.fromJson(jsonDecode(json));
  }

  Future<KnowledgeIngestionStatsModel> indexKnowledgeFolder(String path) async {
    _requireRust();
    if (path.trim().isEmpty) {
      throw ArgumentError.value(path, 'path', 'must not be empty');
    }
    final json = await rust_bridge.indexBridgeFolder(path: path);
    return KnowledgeIngestionStatsModel.fromJson(_decodeObject(json));
  }

  Future<List<KnowledgeSearchResultModel>> searchKnowledge(
    String query, {
    int topK = 5,
  }) async {
    _requireRust();
    if (query.trim().isEmpty) {
      throw ArgumentError.value(query, 'query', 'must not be empty');
    }
    if (topK <= 0) {
      throw ArgumentError.value(topK, 'topK', 'must be greater than zero');
    }
    final json = await rust_bridge.searchBridgeKnowledgeBase(
      query: query.trim(),
      topK: topK,
    );
    return _decodeList(json)
        .map((item) => KnowledgeSearchResultModel.fromJson(
            Map<String, dynamic>.from(item as Map)))
        .toList(growable: false);
  }

  int estimateVramUsage(int contextLength, String kvQuant) {
    _requireRust();
    return rust_bridge.estimateBridgeVramUsage(
        contextLength: contextLength, kvQuant: kvQuant);
  }

  Future<List<SessionRecord>> listSessions() async {
    _requireRust();
    return _decodeList(rust_bridge.listBridgeSessionsJson())
        .map((item) =>
            SessionRecord.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<SessionRecord> createSession([String? title]) async {
    _requireRust();
    return SessionRecord.fromJson(
        _decodeObject(rust_bridge.createBridgeSessionJson(title: title)));
  }

  Future<SessionRecord> renameSession(String sessionId, String title) async {
    _requireRust();
    return SessionRecord.fromJson(_decodeObject(
      rust_bridge.renameBridgeSessionJson(sessionId: sessionId, title: title),
    ));
  }

  Future<SessionDeleteResult> deleteSession(
    String sessionId,
    String confirmation,
  ) async {
    _requireRust();
    return SessionDeleteResult.fromJson(_decodeObject(
      rust_bridge.deleteBridgeSessionJson(
        sessionId: sessionId,
        confirmation: confirmation,
      ),
    ));
  }

  Future<List<MessageRecord>> getSessionMessages(String sessionId) async {
    _requireRust();
    return _decodeList(
            rust_bridge.getBridgeSessionMessagesJson(sessionId: sessionId))
        .map((item) =>
            MessageRecord.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<void> switchSession(String sessionId) async {
    _requireRust();
    rust_bridge.switchBridgeSessionJson(sessionId: sessionId);
  }

  Future<SessionRecord> branchSession(String messageId, [String? title]) async {
    _requireRust();
    return SessionRecord.fromJson(_decodeObject(rust_bridge
        .branchBridgeSessionJson(messageId: messageId, title: title)));
  }

  Future<List<SessionTreeNode>> getSessionTree(String sessionId) async {
    _requireRust();
    return _decodeList(
            rust_bridge.getBridgeSessionTreeJson(sessionId: sessionId))
        .map((item) =>
            SessionTreeNode.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<ContextStats> getContextStats() async {
    _requireRust();
    return ContextStats.fromJson(
        _decodeObject(rust_bridge.getBridgeContextStatsJson()));
  }

  Future<void> approveTool(String requestId, bool approved) async {
    _requireRust();
    rust_bridge.approveBridgeTool(requestId: requestId, approved: approved);
  }

  Future<void> cancelStream(int streamId) async {
    _requireRust();
    if (streamId <= 0) {
      throw ArgumentError.value(
          streamId, 'streamId', 'must be a Rust stream ID');
    }
    rust_bridge.cancelBridgeStream(streamId: streamId);
  }

  bool getDebugMode() {
    _requireRust();
    return rust_bridge.getDebugMode();
  }

  Future<void> setDebugMode(bool enabled) async {
    _requireRust();
    rust_bridge.setDebugMode(enabled: enabled);
  }

  Future<List<SkillManifest>> scanSkills() async {
    _requireRust();
    return _decodeList(rust_bridge.scanBridgeSkillsJson())
        .map((item) =>
            SkillManifest.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<SkillCatalogSnapshotModel> scanSkillCatalog() async {
    _requireRust();
    return SkillCatalogSnapshotModel.fromJson(
        _decodeObject(rust_bridge.scanBridgeSkillCatalogSnapshotJson()));
  }

  Future<void> installSkill(SkillManifest skill) async {
    _requireRust();
    final source = skill.source == null
        ? (skill.installPath ?? skill.name)
        : jsonEncode(skill.source);
    await rust_bridge.installBridgeSkill(
      source: source,
      skillName: skill.displayName ?? skill.name,
      installationRoot: skill.installationRoot,
    );
  }

  Future<bool> removeSkill(SkillManifest skill) async {
    _requireRust();
    final path = skill.installPath;
    if (path == null || !skill.canRemove) {
      throw StateError('This skill has no removable app-managed install path');
    }
    return rust_bridge.removeBridgeSkill(installPath: path);
  }

  Future<List<String>> scanAvailableModels() async {
    _requireRust();
    return _decodeList(rust_bridge.scanBridgeModelsJson())
        .map((item) => item.toString())
        .toList();
  }

  Future<void> openModelsDirectory() async {
    final config = getConfig();
    await _openPathInExplorer(_resolveConfiguredPath(config.modelPath));
  }

  Future<void> openDataDirectory() async {
    await _openPathInExplorer(_resolveConfiguredPath('data'));
  }

  String _resolveConfiguredPath(String configuredPath) {
    final configured = p.normalize(configuredPath);
    if (p.isAbsolute(configured)) return configured;

    final executableDir = File(Platform.resolvedExecutable).parent.path;
    final candidates = [
      p.join(Directory.current.path, configured),
      p.join(executableDir, configured),
    ];
    for (final candidate in candidates) {
      if (Directory(candidate).existsSync()) return p.normalize(candidate);
    }
    return p.normalize(p.join(executableDir, configured));
  }

  Future<void> openDesktopDirectory() =>
      _openPathInExplorer(_resolveDesktopPath());

  String _resolveDesktopPath() {
    final desktop = Directory(p.join(
        Platform.environment['USERPROFILE'] ??
            Platform.environment['HOME'] ??
            Directory.current.path,
        'Desktop'));
    return desktop.existsSync()
        ? desktop.path
        : p.join(Directory.current.path, 'data', 'exports');
  }

  Future<void> _openPathInExplorer(String path) async {
    try {
      if (Platform.isWindows) {
        await Process.run('explorer.exe', [path]);
      } else if (Platform.isMacOS) {
        await Process.run('open', [path]);
      } else {
        await Process.run('xdg-open', [path]);
      }
    } catch (error) {
      throw StateError('Could not open directory "$path": $error');
    }
  }

  Future<String> exportDebugLogToDesktop({
    String? sessionId,
  }) async {
    _requireRust();
    return rust_bridge.exportBridgeDebugLog(sessionId: sessionId);
  }

  Future<String> exportFullBackupJson() async {
    _requireRust();
    return rust_bridge.exportBridgeFullBackup();
  }

  Future<int> validateFullBackupFile(String filePath) async {
    _requireRust();
    final operationId =
        await rust_bridge.validateBridgeFullBackupFile(path: filePath);
    return _decodeBackupOperationId(operationId);
  }

  Future<int> restoreFullBackupFile({
    required String filePath,
    required String destructiveConfirmation,
  }) async {
    _requireRust();
    final operationId = await rust_bridge.restoreBridgeFullBackupFile(
      path: filePath,
      destructiveConfirmation: destructiveConfirmation,
    );
    return _decodeBackupOperationId(operationId);
  }

  Map<String, dynamic> getFullBackupOperationStatusJson(int operationId) {
    _requireRust();
    return _decodeObject(
      rust_bridge.getBridgeFullBackupOperationStatusJson(
        operationId: operationId,
      ),
    );
  }

  Future<List<TrustDomainModel>> listTrustedDomains({String? search}) async {
    _requireRust();
    return _decodeList(rust_bridge.listBridgeTrustedDomainsJson(
            limit: 500, offset: 0, search: search))
        .map((item) =>
            TrustDomainModel.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  /// Current explicit user preferences, keyed by the normalized domain.
  Map<String, int> getDomainPreferences() {
    _requireRust();
    final rows = _decodeList(rust_bridge.getBridgeDomainPreferencesJson());
    return Map.unmodifiable({
      for (final row in rows)
        if (row is Map &&
            row['domain'] is String &&
            (row['preference'] == -1 || row['preference'] == 1))
          row['domain'] as String: row['preference'] as int,
    });
  }

  /// Replace or clear one explicit user-owned domain preference.
  Future<void> setDomainPreference(String domain, int? preference) async {
    _requireRust();
    final normalizedDomain = domain.trim().toLowerCase();
    if (normalizedDomain.isEmpty ||
        normalizedDomain.contains('/') ||
        normalizedDomain.contains('@')) {
      throw ArgumentError.value(domain, 'domain', 'must be a domain name');
    }
    if (preference != null && preference != -1 && preference != 1) {
      throw ArgumentError.value(
          preference, 'preference', 'must be -1, 1, or null');
    }
    final result = rust_bridge.setBridgeDomainPreferenceJson(
      domain: normalizedDomain,
      preference: preference,
    );
    if (result.trim().isEmpty || result.trim() == 'null') return;
    final decoded = _decodeObject(result);
    if (decoded['domain'] != normalizedDomain ||
        (decoded['preference'] != -1 && decoded['preference'] != 1)) {
      throw const FormatException(
          'Rust returned an invalid domain preference.');
    }
  }

  void openSourceUrl(String url) {
    _requireRust();
    rust_bridge.openBridgeSourceUrl(url: url);
  }

  Future<TrustDomainModel> rateSourceTrust(String domain, double score) async {
    _requireRust();
    return TrustDomainModel.fromJson(_decodeObject(
        rust_bridge.rateBridgeDomainJson(domain: domain, rating: score)));
  }

  Future<bool> deleteTrustedDomain(String domain) async {
    _requireRust();
    return rust_bridge.deleteBridgeDomain(domain: domain);
  }

  Future<StorageStatsModel> getStorageStats() async {
    _requireRust();
    return StorageStatsModel.fromJson(
        _decodeObject(rust_bridge.getBridgeStorageStatsJson()));
  }

  Future<List<MemoryRecordModel>> listMemories() async {
    _requireRust();
    final json = rust_bridge.listBridgeMemoriesJson(
      filterJson: jsonEncode({'include_forgotten': false}),
    );
    return _decodeList(json)
        .map((item) =>
            MemoryRecordModel.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<MemoryRecordModel> updateMemory({
    required String id,
    required MemoryScopeModel scope,
    required String key,
    required String text,
  }) async {
    _requireRust();
    final json = rust_bridge.updateBridgeMemoryJson(
      memoryId: id,
      updateJson: jsonEncode({
        'scope': scope.toJson(),
        'key': key,
        'text': text,
      }),
    );
    return MemoryRecordModel.fromJson(_decodeObject(json));
  }

  Future<bool> forgetMemory({
    required String id,
    required MemoryScopeModel scope,
  }) async {
    _requireRust();
    return rust_bridge.forgetBridgeMemory(
      memoryId: id,
      scopeJson: jsonEncode(scope.toJson()),
    );
  }

  Future<List<MemoryRecordModel>> listMemoryCandidates() async {
    _requireRust();
    return _decodeList(rust_bridge.listBridgeMemoryCandidatesJson())
        .map((item) =>
            MemoryRecordModel.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  Future<MemoryRecordModel> acceptMemoryCandidate({
    required String id,
    required MemoryScopeModel scope,
    String? correctedKey,
    String? correctedText,
    String? supersedesMemoryId,
  }) async {
    _requireRust();
    if ((correctedKey == null) != (correctedText == null)) {
      throw ArgumentError(
          'A memory correction must include both a key and its text.');
    }
    final correctionJson = correctedKey == null
        ? null
        : jsonEncode({'key': correctedKey, 'text': correctedText});
    final json = rust_bridge.acceptBridgeMemoryCandidateJson(
      memoryId: id,
      scopeJson: jsonEncode(scope.toJson()),
      correctionJson: correctionJson,
      supersedesMemoryId: supersedesMemoryId,
    );
    return MemoryRecordModel.fromJson(_decodeObject(json));
  }

  Future<bool> rejectMemoryCandidate({required String id}) async {
    _requireRust();
    return rust_bridge.rejectBridgeMemoryCandidate(memoryId: id);
  }

  Future<List<MemoryCandidateAttemptStatusModel>>
      listRecentMemoryCandidateAttempts() async {
    _requireRust();
    return _decodeList(rust_bridge.listBridgeMemoryCandidateAttemptsJson())
        .map((item) => MemoryCandidateAttemptStatusModel.fromJson(
            Map<String, dynamic>.from(item as Map)))
        .toList();
  }

  bool get conversationMemoryLearningEnabled {
    return getConfig().conversationMemoryLearningEnabled;
  }

  Future<void> setConversationMemoryLearningEnabled(bool enabled) async {
    final config = getConfig();
    await saveConfig(config.copyWith(
      conversationMemoryLearningEnabled: enabled,
    ));
  }

  Future<int> wipeVectorCache() async {
    _requireRust();
    return rust_bridge.wipeBridgeVectorCache();
  }

  Future<int> resetTrustScores() async {
    _requireRust();
    return rust_bridge.resetBridgeTrustScores();
  }

  Future<void> clearAllSessions() async {
    _requireRust();
    rust_bridge.clearBridgeConversations();
  }

  Future<List<Map<String, dynamic>>> fetchToolDefinitions() async {
    _requireRust();
    return (jsonDecode(rust_bridge.getBridgeToolDefinitionsJson()) as List)
        .map((item) => Map<String, dynamic>.from(item as Map))
        .toList();
  }

  Stream<StreamEvent> sendMessageStream(
    String prompt, {
    String? sessionId,
    bool? enableThinking,
    int? thinkingLevel,
    bool? enableInternet,
  }) async* {
    _requireRust();
    final streamId = rust_bridge.allocateBridgeStreamId();
    _activeRustStreamId = streamId;
    try {
      final options = rust_bridge.BridgeChatOptions(
        enableThinking: enableThinking,
        thinkingLevel: thinkingLevel,
        enableInternet: enableInternet,
      );
      await for (final event in rust_bridge.startChatStream(
        streamId: streamId,
        message: prompt,
        sessionId: sessionId,
        options: options,
      )) {
        yield _fromRustStreamEvent(event);
      }
    } finally {
      if (_activeRustStreamId == streamId) _activeRustStreamId = null;
    }
  }

  StreamEvent _fromRustStreamEvent(rust_bridge.BridgeStreamEvent event) {
    final type = switch (event.kind) {
      'token' => StreamEventType.token,
      'thoughtDelta' => StreamEventType.thoughtDelta,
      'toolApprovalRequired' => StreamEventType.toolApprovalRequired,
      'toolStarted' => StreamEventType.toolStarted,
      'toolFinished' => StreamEventType.toolFinished,
      'contextUpdate' => StreamEventType.contextUpdate,
      'completed' => StreamEventType.completed,
      'cancelled' => StreamEventType.cancelled,
      'error' => StreamEventType.error,
      _ => StreamEventType.error,
    };
    Map<String, dynamic>? arguments;
    if (event.argumentsJson != null) {
      arguments =
          Map<String, dynamic>.from(jsonDecode(event.argumentsJson!) as Map);
    }
    ContextStats? stats;
    if (event.contextStatsJson != null) {
      stats = ContextStats.fromJson(_decodeObject(event.contextStatsJson!));
    }
    final sourcesJson = event.sourcesJson;
    final sources = event.kind == 'toolFinished'
        ? SourceEvidence.decodeList(sourcesJson)
        : const <SourceEvidence>[];
    final isToolLifecycle =
        event.kind == 'toolStarted' || event.kind == 'toolFinished';
    return StreamEvent(
      type: type,
      delta: event.delta,
      fullContent: event.fullContent,
      requestId: event.kind == 'toolApprovalRequired' ? event.requestId : null,
      toolCallId: isToolLifecycle ? event.requestId : null,
      toolName: event.toolName,
      arguments: arguments,
      output: event.output,
      sourcesJson: sourcesJson,
      sources: sources,
      success: event.success,
      stats: stats,
      errorMessage: event.errorMessage,
    );
  }
}
