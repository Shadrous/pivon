import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:path/path.dart' as p;
import 'package:piertanova/bridge/generated/bridge.dart' as rust_bridge;
import 'package:piertanova/bridge/generated/frb_generated.dart';

import '../models/config_model.dart';
import '../models/hardware_model.dart';
import '../models/session_model.dart';
import '../models/skill_model.dart';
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

  Future<void> installSkill(SkillManifest skill) async {
    _requireRust();
    final source = skill.installPath ?? skill.name;
    await rust_bridge.installBridgeSkill(source: source, skillName: skill.name);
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

  Future<List<TrustDomainModel>> listTrustedDomains({String? search}) async {
    _requireRust();
    return _decodeList(rust_bridge.listBridgeTrustedDomainsJson(
            limit: 500, offset: 0, search: search))
        .map((item) =>
            TrustDomainModel.fromJson(Map<String, dynamic>.from(item as Map)))
        .toList();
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
    return StreamEvent(
      type: type,
      delta: event.delta,
      fullContent: event.fullContent,
      requestId: event.requestId,
      toolName: event.toolName,
      arguments: arguments,
      output: event.output,
      success: event.success,
      stats: stats,
      errorMessage: event.errorMessage,
    );
  }
}
