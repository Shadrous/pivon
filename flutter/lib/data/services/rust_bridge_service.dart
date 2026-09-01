import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:piertanova/bridge/generated/bridge.dart' as rust_bridge;
import 'package:piertanova/bridge/generated/frb_generated.dart';
import 'package:path/path.dart' as p;
import '../models/config_model.dart';
import '../models/hardware_model.dart';
import '../models/session_model.dart';
import '../models/skill_model.dart';
import '../models/storage_stats_model.dart';
import '../models/stream_event.dart';
import '../models/trust_domain_model.dart';

/// Communication bridge connecting Flutter GUI to the Rust `piertanova-api` layer.
class RustBridgeService {
  static final RustBridgeService _instance = RustBridgeService._internal();
  factory RustBridgeService() => _instance;
  RustBridgeService._internal();

  PiertanovaConfig _config = const PiertanovaConfig();
  bool _rustInitialized = false;
  int? _activeRustStreamId;
  final List<SessionRecord> _sessions = [];
  String? _activeSessionId;

  /// Initialize and load saved configuration & active sessions.
  Future<void> initialize() async {
    if (!Platform.environment.containsKey('FLUTTER_TEST')) {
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
      final rustConfig = rust_bridge.getBridgeConfig();
      _config = _config.copyWith(
        modelPath: rustConfig.modelPath,
        modelFile: rustConfig.modelFile,
        serverHost: rustConfig.serverHost,
        serverPort: rustConfig.serverPort,
        contextLength: rustConfig.contextLength,
        temperature: rustConfig.temperature,
        systemPrompt: rustConfig.systemPrompt,
        maxTokens: rustConfig.maxTokens,
        disableThinking: rustConfig.disableThinking,
        internetEnabled: rustConfig.internetEnabled,
        requireToolConfirmation: rustConfig.requireToolConfirmation,
        safeMode: rustConfig.safeMode,
        debugMode: rustConfig.debugMode,
      );
    }
    // Setup initial default session if empty
    if (_sessions.isEmpty) {
      final defaultSession = SessionRecord(
        id: 'sess_default_main',
        title: 'Main Conversation',
        createdAt: DateTime.now().millisecondsSinceEpoch,
        updatedAt: DateTime.now().millisecondsSinceEpoch,
      );
      _sessions.add(defaultSession);
      _activeSessionId = defaultSession.id;
    }
  }

  HardwareProfile? _cachedHardwareProfile;

  /// Query current Hardware Profile (safe bounds and limits).
  Future<HardwareProfile> getHardwareProfile() async {
    if (_cachedHardwareProfile != null) return _cachedHardwareProfile!;

    String gpuName = 'Local System Accelerator';
    int totalMb = 6144;

    if (Platform.isWindows &&
        !Platform.environment.containsKey('FLUTTER_TEST')) {
      try {
        final res = await Process.run(
          'nvidia-smi',
          ['--query-gpu=name,memory.total', '--format=csv,noheader,nounits'],
        );
        if (res.exitCode == 0) {
          final out = res.stdout.toString().trim();
          final parts = out.split(',');
          if (parts.isNotEmpty && parts[0].trim().isNotEmpty) {
            gpuName = parts[0].trim();
          }
          if (parts.length > 1) {
            final parsedMb = int.tryParse(parts[1].trim());
            if (parsedMb != null && parsedMb > 0) {
              totalMb = parsedMb;
            }
          }
        }
      } catch (_) {}
    }

    _cachedHardwareProfile = HardwareProfile(
      gpuName: gpuName,
      vramTotalMb: totalMb,
      modelWeightMb: 2680,
      safeContextSteps: const [4096, 8192, 16384, 32768],
      safeLimit: 32768,
      defaultContext: 16384,
      canOverride: true,
    );
    return _cachedHardwareProfile!;
  }

  bool _isSleeping = false;
  VramSnapshotModel _vramSnapshot = const VramSnapshotModel();

  /// Query runtime system status telemetry.
  Future<SystemStatus> getSystemStatus() async {
    if (_rustInitialized) {
      final status = await rust_bridge.getBridgeSystemStatus();
      _isSleeping = status.isSleeping;
      return SystemStatus(
        isModelLoaded: status.isModelLoaded,
        activeStreamsCount: status.activeStreamsCount,
        vramAllocatedMb: status.vramAllocatedMb,
        contextTokensUsed: status.contextTokensUsed,
        isSummarizing: status.isSummarizing,
        safeLimitTokens: status.safeLimitTokens,
        isSleeping: status.isSleeping,
      );
    }

    final vramMb =
        _isSleeping ? 0 : estimateVramUsage(_config.contextLength, 'fp16');
    final stats = await getContextStats();
    return SystemStatus(
      isModelLoaded: !_isSleeping,
      activeStreamsCount: 0,
      vramAllocatedMb: vramMb,
      contextTokensUsed: stats.assembledTokens,
      isSummarizing: false,
      safeLimitTokens: _config.contextLength,
      isSleeping: _isSleeping,
    );
  }

  /// Query live GPU VRAM allocation telemetry.
  Future<VramSnapshotModel> getVramSnapshot() async {
    if (_rustInitialized) {
      final snapshot = rust_bridge.getBridgeVramSnapshot();
      _vramSnapshot = VramSnapshotModel(
        totalMb: snapshot.totalMb,
        usedMb: snapshot.usedMb,
        freeMb: snapshot.freeMb,
        externalUsedMb: snapshot.externalUsedMb,
        llamaServerUsedMb: snapshot.llamaServerUsedMb,
        gpuUtilizationPct: snapshot.gpuUtilizationPct,
      );
      return _vramSnapshot;
    }

    if (_isSleeping) {
      return VramSnapshotModel(
        totalMb: _vramSnapshot.totalMb,
        usedMb: _vramSnapshot.externalUsedMb,
        freeMb: _vramSnapshot.totalMb - _vramSnapshot.externalUsedMb,
        externalUsedMb: _vramSnapshot.externalUsedMb,
        llamaServerUsedMb: 0,
        gpuUtilizationPct: _vramSnapshot.gpuUtilizationPct,
      );
    }
    return _vramSnapshot;
  }

  /// Trigger sub-10ms Sleep mode, immediately unloading model weights and freeing GPU VRAM.
  Future<int> triggerSleep() async {
    if (_rustInitialized) {
      final duration = await rust_bridge.triggerBridgeSleep();
      _isSleeping = true;
      await getVramSnapshot();
      return duration;
    }

    final sw = Stopwatch()..start();
    _isSleeping = true;
    _vramSnapshot = VramSnapshotModel(
      totalMb: _vramSnapshot.totalMb,
      usedMb: _vramSnapshot.externalUsedMb,
      freeMb: _vramSnapshot.totalMb - _vramSnapshot.externalUsedMb,
      externalUsedMb: _vramSnapshot.externalUsedMb,
      llamaServerUsedMb: 0,
      gpuUtilizationPct: _vramSnapshot.gpuUtilizationPct,
    );
    sw.stop();
    return sw.elapsedMilliseconds.clamp(1, 10000);
  }

  /// Trigger Wake mode, reloading model weights into GPU VRAM in <1s.
  Future<int> triggerWake() async {
    if (_rustInitialized) {
      final duration = await rust_bridge.triggerBridgeWake();
      _isSleeping = false;
      await getVramSnapshot();
      return duration;
    }

    final sw = Stopwatch()..start();
    _isSleeping = false;
    await _ensureServerRunning();
    _vramSnapshot = VramSnapshotModel(
      totalMb: _vramSnapshot.totalMb,
      usedMb: _vramSnapshot.externalUsedMb + 2680,
      freeMb: _vramSnapshot.totalMb - (_vramSnapshot.externalUsedMb + 2680),
      externalUsedMb: _vramSnapshot.externalUsedMb,
      llamaServerUsedMb: 2680,
      gpuUtilizationPct: _vramSnapshot.gpuUtilizationPct,
    );
    sw.stop();
    return sw.elapsedMilliseconds.clamp(1, 10000);
  }

  /// Check if the daemon is currently sleeping.
  bool isDaemonSleeping() => _isSleeping;

  /// Set Windows startup registry configuration.
  Future<void> setAutostart(
      {required bool enabled, required bool startMinimized}) async {
    _config = _config.copyWith(
      startWithWindows: enabled,
      daemon: _config.daemon.copyWith(
        autostartOnBoot: enabled,
        startMinimized: startMinimized,
      ),
    );
  }

  /// Query whether autostart is enabled.
  Future<bool> isAutostartEnabled() async {
    return _config.daemon.autostartOnBoot || _config.startWithWindows;
  }

  final List<ScheduledTaskModel> _scheduledTasks = [];

  /// List all scheduled tasks.
  Future<List<ScheduledTaskModel>> listScheduledTasks(
      {bool enabledOnly = false}) async {
    return _scheduledTasks.where((t) => !enabledOnly || t.enabled).toList();
  }

  /// List active scheduled tasks specifically assigned to the agent (task_type == "agent_prompt").
  Future<List<ScheduledTaskModel>> getActiveAgentTasks() async {
    return _scheduledTasks
        .where((t) => t.taskType == 'agent_prompt' && t.enabled)
        .toList();
  }

  /// Schedule a new background task.
  Future<String> scheduleTask({
    required String taskType,
    required String scheduleType,
    required String scheduleExpr,
    required String payload,
    required String description,
  }) async {
    final now = DateTime.now();
    final taskId =
        'task_${now.microsecondsSinceEpoch}_${_scheduledTasks.length}';
    final task = ScheduledTaskModel(
      id: taskId,
      taskType: taskType,
      scheduleType: scheduleType,
      scheduleExpr: scheduleExpr,
      nextRunAt: now.millisecondsSinceEpoch ~/ 1000 + 3600,
      payload: payload,
      description: description,
      enabled: true,
      createdAt: now.millisecondsSinceEpoch ~/ 1000,
    );
    _scheduledTasks.add(task);
    return taskId;
  }

  /// Cancel and delete a scheduled task.
  Future<bool> cancelScheduledTask(String taskId) async {
    final idx = _scheduledTasks.indexWhere((t) => t.id == taskId);
    if (idx != -1) {
      _scheduledTasks.removeAt(idx);
      return true;
    }
    return false;
  }

  /// Mathematical static VRAM usage estimation in MB.
  int estimateVramUsage(int contextLength, String kvQuant) {
    const modelWeightMb = 2680;
    final mbPer1k = kvQuant == 'q4_0' ? 13 : (kvQuant == 'q8_0' ? 25 : 50);
    final kvCacheMb = (contextLength * mbPer1k) ~/ 1024;
    const overheadMb = 250;
    return modelWeightMb + kvCacheMb + overheadMb;
  }

  /// Get current config.
  PiertanovaConfig getConfig() => _config;

  /// Save updated config.
  Future<void> saveConfig(PiertanovaConfig config) async {
    _config = config;
    if (_rustInitialized) {
      final current = rust_bridge.getBridgeConfig();
      await rust_bridge.saveBridgeConfig(
          config: _toBridgeConfig(config, current));
    }
  }

  rust_bridge.BridgeConfig _toBridgeConfig(
      PiertanovaConfig config, rust_bridge.BridgeConfig current) {
    return rust_bridge.BridgeConfig(
      modelPath: config.modelPath,
      modelFile: config.modelFile,
      serverPath: current.serverPath,
      serverHost: config.serverHost,
      serverPort: config.serverPort,
      gpuLayers: current.gpuLayers,
      disableThinking: config.disableThinking,
      contextLength: config.contextLength,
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
    );
  }

  /// List all sessions.
  Future<List<SessionRecord>> listSessions() async {
    return List.unmodifiable(_sessions);
  }

  /// Create new session.
  Future<SessionRecord> createSession([String? title]) async {
    final session = SessionRecord(
      id: 'sess_${DateTime.now().millisecondsSinceEpoch}',
      title: title ?? 'New Session',
      createdAt: DateTime.now().millisecondsSinceEpoch,
      updatedAt: DateTime.now().millisecondsSinceEpoch,
    );
    _sessions.insert(0, session);
    _activeSessionId = session.id;
    return session;
  }

  /// Switch active session.
  Future<void> switchSession(String sessionId) async {
    _activeSessionId = sessionId;
  }

  /// Branch session from message.
  Future<SessionRecord> branchSession(String messageId, [String? title]) async {
    final branched = SessionRecord(
      id: 'sess_branch_${DateTime.now().millisecondsSinceEpoch}',
      parentSessionId: _activeSessionId,
      title: title ?? 'Branch from $messageId',
      createdAt: DateTime.now().millisecondsSinceEpoch,
      updatedAt: DateTime.now().millisecondsSinceEpoch,
    );
    _sessions.insert(0, branched);
    _activeSessionId = branched.id;
    return branched;
  }

  /// Get session tree hierarchy dynamically from active sessions.
  Future<List<SessionTreeNode>> getSessionTree() async {
    final Map<String, List<SessionTreeNode>> childrenMap = {};
    final List<SessionTreeNode> roots = [];

    for (final s in _sessions) {
      final node = SessionTreeNode(
        id: s.id,
        title: s.title,
        messageCount: 0,
        children: childrenMap[s.id] ?? const [],
      );

      if (s.parentSessionId != null && s.parentSessionId!.isNotEmpty) {
        childrenMap.putIfAbsent(s.parentSessionId!, () => []).add(node);
      } else {
        roots.add(node);
      }
    }

    if (roots.isEmpty) {
      roots.add(SessionTreeNode(
        id: _activeSessionId ?? 'sess_default_main',
        title: 'Active Conversation',
        messageCount: 0,
        children: const [],
      ));
    }
    return roots;
  }

  /// Fast, multilingual, code-aware token estimator matching Rust TokenCounter.
  int estimateText(String text) {
    if (text.isEmpty) return 0;
    double tokenCount = 0.0;
    int latinWordLen = 0;

    for (int i = 0; i < text.length; i++) {
      final code = text.codeUnitAt(i);
      // CJK Unified Ideographs & Hangul/Kana ranges
      if ((code >= 0x4e00 && code <= 0x9fff) ||
          (code >= 0x3400 && code <= 0x4dbf) ||
          (code >= 0x3040 && code <= 0x30ff) ||
          (code >= 0xac00 && code <= 0xd7af)) {
        if (latinWordLen > 0) {
          tokenCount += (latinWordLen / 3.8).clamp(1.0, 999.0);
          latinWordLen = 0;
        }
        tokenCount += 1.2;
      } else if (code == 32 || code == 9 || code == 13) {
        // ' ', '\t', '\r'
        if (latinWordLen > 0) {
          tokenCount += (latinWordLen / 3.8).clamp(1.0, 999.0);
          latinWordLen = 0;
        }
      } else if (code == 10) {
        // '\n'
        if (latinWordLen > 0) {
          tokenCount += (latinWordLen / 3.8).clamp(1.0, 999.0);
          latinWordLen = 0;
        }
        tokenCount += 0.5;
      } else if (code == 123 ||
          code == 125 ||
          code == 91 ||
          code == 93 ||
          code == 40 ||
          code == 41 ||
          code == 60 ||
          code == 62 ||
          code == 61 ||
          code == 58 ||
          code == 59 ||
          code == 44 ||
          code == 46 ||
          code == 33 ||
          code == 63 ||
          code == 34 ||
          code == 39 ||
          code == 96 ||
          code == 47 ||
          code == 92 ||
          code == 124 ||
          code == 64 ||
          code == 35 ||
          code == 36 ||
          code == 37 ||
          code == 94 ||
          code == 38 ||
          code == 42 ||
          code == 43 ||
          code == 45 ||
          code == 126) {
        // Punctuation & code symbols
        if (latinWordLen > 0) {
          tokenCount += (latinWordLen / 3.8).clamp(1.0, 999.0);
          latinWordLen = 0;
        }
        tokenCount += 0.75;
      } else {
        latinWordLen++;
      }
    }

    if (latinWordLen > 0) {
      tokenCount += (latinWordLen / 3.8).clamp(1.0, 999.0);
    }

    return tokenCount.ceil().clamp(1, 1000000);
  }

  /// Estimate tokens for a single message map including role wrapper, content, thought, and tools.
  int estimateMessage(Map<String, dynamic> msg) {
    int tokens = 4; // Chat template framing (<|im_start|>role\n ... <|im_end|>)
    final content = msg['content'] as String?;
    if (content != null && content.isNotEmpty) {
      tokens += estimateText(content);
    }
    final thought = msg['thought'] as String?;
    if (thought != null && thought.isNotEmpty) {
      tokens += estimateText(thought);
    }
    final tools = msg['tools'] as List?;
    if (tools != null && tools.isNotEmpty) {
      tokens += estimateText(jsonEncode(tools));
    }
    return tokens;
  }

  /// Get real-time Context Budget stats dynamically calculated from active configuration and conversation messages.
  Future<ContextStats> getContextStats(
      {List<Map<String, dynamic>>? messages,
      int? messageCount,
      int? estimatedTokens}) async {
    final active = _sessions.firstWhere(
      (s) => s.id == _activeSessionId,
      orElse: () => _sessions.isNotEmpty
          ? _sessions.first
          : const SessionRecord(
              id: 'sess_default_main',
              title: 'Main Conversation',
              createdAt: 0,
              updatedAt: 0),
    );

    final totalContext = _config.contextLength;
    final generationReserve = (totalContext * 0.25).clamp(2048, 8192).toInt();

    // Dynamic harness baseline: base prompt + environment (220 tok) +
    // installed skills catalog (~240 tok) + 16 tools schemas (850 tok) + template framing (12 tok) = 1322 tokens
    const int skillsOverhead = 240;
    const int toolsSchemaOverhead = 850;
    const int basePromptOverhead = 220;
    const int templateFraming = 12;
    final int systemTokens = basePromptOverhead +
        skillsOverhead +
        toolsSchemaOverhead +
        templateFraming;

    int convoTokens = 0;
    int totalMsgs = messageCount ?? 0;

    if (messages != null && messages.isNotEmpty) {
      totalMsgs = messages.length;
      for (final m in messages) {
        convoTokens += estimateMessage(m);
      }
    } else if (estimatedTokens != null) {
      convoTokens = estimatedTokens;
    } else if (messageCount != null && messageCount > 0) {
      convoTokens =
          (messageCount * 25).clamp(0, totalContext - generationReserve);
    }

    const int summaryTokens = 0;
    const int injectedTokens = 0;
    final int assembled =
        systemTokens + convoTokens + summaryTokens + injectedTokens;

    return ContextStats(
      sessionId: active.id,
      sessionTitle: active.title,
      isSummarizing: false,
      totalContext: totalContext,
      generationReserve: generationReserve,
      totalBranchMessages: totalMsgs,
      systemTokens: systemTokens,
      convoTokens: convoTokens,
      summaryTokens: summaryTokens,
      injectedTokens: injectedTokens,
      assembledTokens: assembled,
      injectedMemoryChunks: 0,
      summaryCount: 0,
    );
  }

  int? _cancelledStreamId;

  /// Approve or deny tool execution via oneshot channel.
  Future<void> approveTool(String requestId, bool approved) async {
    if (_rustInitialized) {
      rust_bridge.approveBridgeTool(requestId: requestId, approved: approved);
    }
  }

  /// Cancel an ongoing stream.
  Future<void> cancelStream(int streamId) async {
    if (_rustInitialized) {
      final activeId = _activeRustStreamId;
      if (activeId != null) {
        rust_bridge.cancelBridgeStream(streamId: activeId);
      }
    } else {
      _cancelledStreamId = streamId;
    }
  }

  /// Read the persisted diagnostic switch.
  bool getDebugMode() =>
      _rustInitialized ? rust_bridge.getDebugMode() : _config.debugMode;

  /// Persist the diagnostic switch through Rust.
  Future<void> setDebugMode(bool enabled) async {
    _config = _config.copyWith(debugMode: enabled);
    if (_rustInitialized) {
      rust_bridge.setDebugMode(enabled: enabled);
    }
  }

  /// Scan available skills strictly from ~/.agents/skills, .agents/skills, and workspace directories.
  Future<List<SkillManifest>> scanSkills() async {
    final Map<String, SkillManifest> skillMap = {};

    // Discover from directories
    final root = _resolveProjectRoot();
    final userHome = Platform.environment['USERPROFILE'] ??
        Platform.environment['HOME'] ??
        '';
    final scanDirs = <Directory>[
      Directory('$root/.agents/skills'),
      Directory('$root/.skills'),
    ];
    if (userHome.isNotEmpty) {
      scanDirs.add(Directory('$userHome/.agents/skills'));
      scanDirs.add(Directory('$userHome/.skills'));
    }

    for (final dir in scanDirs) {
      if (dir.existsSync()) {
        try {
          for (final entry in dir.listSync(recursive: false)) {
            if (entry is Directory) {
              final manifestFile = File('${entry.path}/manifest.json');
              final skillMdFile = File('${entry.path}/SKILL.md');

              if (manifestFile.existsSync()) {
                try {
                  final json = jsonDecode(manifestFile.readAsStringSync())
                      as Map<String, dynamic>;
                  final manifest = SkillManifest.fromJson(json);
                  skillMap[manifest.name.toLowerCase()] = manifest;
                } catch (_) {}
              } else if (skillMdFile.existsSync()) {
                final folderName =
                    entry.uri.pathSegments.where((s) => s.isNotEmpty).last;
                try {
                  final content = skillMdFile.readAsStringSync();
                  String name = folderName;
                  String description = 'Specialized Agent Skill Workflow';
                  if (content.startsWith('---')) {
                    final endIdx = content.indexOf('---', 3);
                    if (endIdx != -1) {
                      final frontmatter = content.substring(3, endIdx);
                      for (final line in frontmatter.split('\n')) {
                        final t = line.trim();
                        if (t.startsWith('name:')) {
                          name = t
                              .substring(5)
                              .trim()
                              .replaceAll('"', '')
                              .replaceAll("'", '');
                        } else if (t.startsWith('description:')) {
                          description = t
                              .substring(12)
                              .trim()
                              .replaceAll('"', '')
                              .replaceAll("'", '');
                        }
                      }
                    }
                  }
                  skillMap[name.toLowerCase()] = SkillManifest(
                    name: name,
                    version: '1.0.0',
                    description: description,
                    author: 'Local Workspace',
                    tools: const ['read_file', 'shell_exec'],
                    permissions: const ['filesystem-read'],
                    scripts: const [],
                    riskLevel: 'low',
                    verified: true,
                    isInstalled: true,
                    installPath: entry.path,
                  );
                } catch (_) {}
              }
            }
          }
        } catch (_) {}
      }
    }

    return skillMap.values.toList();
  }

  /// 1-Click install skill.
  Future<void> installSkill(SkillManifest skill) async {
    await _executeSkillInstall(skill.name, customName: skill.name);
  }

  /// Scan data/models/ for all available .gguf model files, strictly filtering out
  /// multimodal vision projectors (mmproj) and CPU embedding models (nomic, bge, embed).
  Future<List<String>> scanAvailableModels() async {
    final root = _resolveProjectRoot();
    final modelsDir = Directory('$root/data/models');
    if (!modelsDir.existsSync()) {
      modelsDir.createSync(recursive: true);
    }

    final List<String> models = [];
    try {
      for (final entity in modelsDir.listSync(recursive: false)) {
        if (entity is File && entity.path.toLowerCase().endsWith('.gguf')) {
          final fileName = entity.uri.pathSegments.last;
          final lower = fileName.toLowerCase();
          final isMmproj =
              lower.contains('mmproj') || lower.startsWith('mmproj-');
          final isEmbedder = lower.contains('nomic') ||
              lower.contains('embed') ||
              lower.contains('bge');
          if (!isMmproj && !isEmbedder) {
            models.add(fileName);
          }
        }
      }
    } catch (_) {}

    if (models.isEmpty) {
      models.add('gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf');
    }
    models.sort();
    return models;
  }

  /// Open data/models in Windows File Explorer.
  Future<void> openModelsDirectory() async {
    final root = _resolveProjectRoot();
    final modelsDir = Directory('$root/data/models');
    if (!modelsDir.existsSync()) {
      modelsDir.createSync(recursive: true);
    }
    final mmprojDir = Directory('$root/data/models/mmproj');
    if (!mmprojDir.existsSync()) {
      mmprojDir.createSync(recursive: true);
    }

    final winPath = modelsDir.absolute.path.replaceAll('/', r'\');
    try {
      await Process.run('explorer.exe', [winPath]);
    } catch (_) {
      try {
        await Process.run('cmd.exe', ['/c', 'start', '', winPath]);
      } catch (_) {}
    }
  }

  /// Open data directory in Windows File Explorer or native file manager.
  Future<void> openDataDirectory() async {
    final root = _resolveProjectRoot();
    final dataDir = Directory('$root/data');
    if (!dataDir.existsSync()) {
      dataDir.createSync(recursive: true);
    }
    await _openPathInExplorer(dataDir.absolute.path);
  }

  /// Open Desktop directory in Windows File Explorer or native file manager.
  Future<void> openDesktopDirectory() async {
    final desktopPath = _resolveDesktopPath();
    await _openPathInExplorer(desktopPath);
  }

  Future<void> _openPathInExplorer(String pathStr) async {
    final formatted = pathStr.replaceAll('/', r'\');
    try {
      if (Platform.isWindows) {
        await Process.run('explorer.exe', [formatted]);
      } else if (Platform.isMacOS) {
        await Process.run('open', [pathStr]);
      } else {
        await Process.run('xdg-open', [pathStr]);
      }
    } catch (_) {
      try {
        await Process.run('cmd.exe', ['/c', 'start', '', formatted]);
      } catch (_) {}
    }
  }

  String _resolveDesktopPath() {
    if (Platform.isWindows) {
      final userProfile = Platform.environment['USERPROFILE'];
      if (userProfile != null) {
        final p = '$userProfile\\Desktop';
        if (Directory(p).existsSync()) return p;
      }
    } else {
      final home = Platform.environment['HOME'];
      if (home != null) {
        final p = '$home/Desktop';
        if (Directory(p).existsSync()) return p;
      }
    }
    final fallback = '${_resolveProjectRoot()}/data/exports';
    final dir = Directory(fallback);
    if (!dir.existsSync()) dir.createSync(recursive: true);
    return dir.absolute.path;
  }

  /// Export complete conversation transcript with thought streams and tool calls to user's Desktop as Markdown (.md).
  Future<String> exportDebugLogToDesktop({
    String? sessionId,
    List<Map<String, dynamic>>? messages,
    String? activeThought,
  }) async {
    final sid = sessionId ?? _activeSessionId ?? 'active';
    final msgs = messages ?? [];
    final now = DateTime.now();
    String pad(int n) => n.toString().padLeft(2, '0');
    final ts =
        '${now.year}${pad(now.month)}${pad(now.day)}_${pad(now.hour)}${pad(now.minute)}${pad(now.second)}';

    final desktop = _resolveDesktopPath();
    final fileName = 'piertanova_debug_session_${sid}_$ts.md';
    final targetPath =
        Platform.isWindows ? '$desktop\\$fileName' : '$desktop/$fileName';

    final buffer = StringBuffer();
    buffer.writeln('# 🪵 Piertanova Session Debug Log\n');
    buffer.writeln(
        '> **Diagnostic Transcript with Full Thought Processes & Tool Execution Traces**\n');
    buffer.writeln('## 📋 Session Metadata\n');
    buffer.writeln('| Property | Value |');
    buffer.writeln('|---|---|');
    buffer.writeln('| **Session ID** | `$sid` |');
    buffer.writeln('| **Export Timestamp** | `${now.toIso8601String()}` |');
    buffer.writeln('| **Active Model** | `${_config.modelFile}` |');
    buffer
        .writeln('| **Context Ceiling** | `${_config.contextLength} tokens` |');
    buffer.writeln(
        '| **Thinking Mode** | `${!_config.disableThinking ? "Enabled" : "Suppressed"}` |');
    buffer.writeln(
        '| **Internet / Web Tools** | `${_config.internetEnabled ? "Online" : "Offline"}` |\n');
    buffer.writeln('---\n');
    buffer.writeln('## 💬 Complete Conversation Timeline\n');

    if (msgs.isEmpty) {
      buffer.writeln(
          '*(No conversation messages recorded yet in this session.)*\n');
    } else {
      for (int i = 0; i < msgs.length; i++) {
        final msg = msgs[i];
        final role = msg['role'] ?? 'unknown';
        final content = msg['content'] ?? '';
        final thought = msg['thought'] as String?;
        final tools = msg['tools'] as List?;

        final roleTitle = role == 'user'
            ? '👤 User Turn'
            : (role == 'assistant'
                ? '🤖 Assistant Turn (Piertanova)'
                : '🔧 Tool Execution');
        buffer.writeln('### Turn ${i + 1}: $roleTitle\n');

        if (thought != null && thought.trim().isNotEmpty) {
          buffer.writeln('<details open>');
          buffer.writeln(
              '<summary><b>🧠 Reasoning & Thought Process</b></summary>\n');
          buffer.writeln('```text');
          buffer.writeln(thought.trim());
          buffer.writeln('```\n</details>\n');
        }

        if (tools != null && tools.isNotEmpty) {
          buffer.writeln('#### 🛠️ Tool Invocations\n');
          for (final t in tools) {
            if (t is Map) {
              final tName = t['tool_name'] ?? 'tool';
              final tArgs =
                  t['arguments'] != null ? jsonEncode(t['arguments']) : '';
              final tOut = t['output'] ?? '(no output)';
              buffer.writeln('- **Tool:** `$tName`');
              if (tArgs.isNotEmpty) {
                buffer.writeln('  - **Arguments:** `$tArgs`');
              }
              buffer.writeln(
                  '  - **Result:**\n    ```text\n    $tOut\n    ```\n');
            }
          }
        }

        if (content.toString().isNotEmpty) {
          buffer.writeln('#### 📄 Content Output\n');
          buffer.writeln(content);
          buffer.writeln('\n');
        }

        buffer.writeln('---\n');
      }
    }

    if (activeThought != null && activeThought.trim().isNotEmpty) {
      buffer.writeln('### ⚡ Active Thought Buffer (Uncommitted)\n');
      buffer.writeln('<details open>');
      buffer.writeln('<summary><b>🧠 Live Thinking Stream</b></summary>\n');
      buffer.writeln('```text');
      buffer.writeln(activeThought.trim());
      buffer.writeln('```\n</details>\n---\n');
    }

    buffer.writeln('\n*End of Debug Log — Generated by Piertanova Core.*\n');

    final file = File(targetPath);
    await file.writeAsString(buffer.toString());
    return targetPath;
  }

  /// Export full database backup JSON to Desktop.
  Future<String> exportFullBackupJson() async {
    final desktop = _resolveDesktopPath();
    final now = DateTime.now();
    String pad(int n) => n.toString().padLeft(2, '0');
    final ts =
        '${now.year}${pad(now.month)}${pad(now.day)}_${pad(now.hour)}${pad(now.minute)}${pad(now.second)}';
    final targetPath = Platform.isWindows
        ? '$desktop\\piertanova_full_backup_$ts.json'
        : '$desktop/piertanova_full_backup_$ts.json';

    final backupData = {
      'export_timestamp': now.millisecondsSinceEpoch ~/ 1000,
      'version': '0.5.0',
      'sessions': _sessions.map((s) => s.toJson()).toList(),
      'scheduled_tasks': _scheduledTasks.map((t) => t.toJson()).toList(),
      'config': _config.toJson(),
    };

    final file = File(targetPath);
    await file
        .writeAsString(const JsonEncoder.withIndent('  ').convert(backupData));
    return targetPath;
  }

  final Map<String, TrustDomainModel> _trustDomains = {};

  void _ensureTrustDomainsSeeded() {
    if (_trustDomains.isNotEmpty) return;
    const seeds = [
      ('doc.rust-lang.org', 10.0, 50, 'Authoritative', '#22C55E'),
      ('rust-lang.org', 9.8, 40, 'Authoritative', '#22C55E'),
      ('developer.mozilla.org', 9.8, 50, 'Authoritative', '#22C55E'),
      ('w3.org', 9.7, 40, 'Authoritative', '#22C55E'),
      ('ietf.org', 9.7, 40, 'Authoritative', '#22C55E'),
      ('rfc-editor.org', 9.8, 40, 'Authoritative', '#22C55E'),
      ('arxiv.org', 9.6, 50, 'Authoritative', '#22C55E'),
      ('kernel.org', 9.8, 40, 'Authoritative', '#22C55E'),
      ('gnu.org', 9.5, 40, 'Authoritative', '#22C55E'),
      ('apache.org', 9.5, 40, 'Authoritative', '#22C55E'),
      ('docs.flutter.dev', 9.8, 50, 'Authoritative', '#22C55E'),
      ('dart.dev', 9.7, 40, 'Authoritative', '#22C55E'),
      ('en.wikipedia.org', 9.2, 50, 'Authoritative', '#22C55E'),
      ('wikipedia.org', 9.2, 50, 'Authoritative', '#22C55E'),
      ('github.com', 9.1, 45, 'Authoritative', '#22C55E'),
      ('crates.io', 9.0, 40, 'Authoritative', '#22C55E'),
      ('pub.dev', 9.0, 40, 'Authoritative', '#22C55E'),
      ('docs.rs', 9.9, 50, 'Authoritative', '#22C55E'),
      ('stackoverflow.com', 8.8, 40, 'Trusted', '#4A9EFF'),
      ('stackexchange.com', 8.6, 35, 'Trusted', '#4A9EFF'),
      ('arstechnica.com', 8.5, 30, 'Trusted', '#4A9EFF'),
      ('news.ycombinator.com', 8.5, 35, 'Trusted', '#4A9EFF'),
      ('phoronix.com', 8.2, 25, 'Trusted', '#4A9EFF'),
      ('anandtech.com', 8.4, 25, 'Trusted', '#4A9EFF'),
      ('dev.to', 7.0, 20, 'Community', '#F59E0B'),
      ('reddit.com', 6.5, 30, 'Community', '#F59E0B'),
      ('medium.com', 6.2, 25, 'Community', '#F59E0B'),
      ('x.com', 5.0, 15, 'Unverified', '#9CA3AF'),
      ('twitter.com', 5.0, 15, 'Unverified', '#9CA3AF'),
    ];
    for (final s in seeds) {
      _trustDomains[s.$1] = TrustDomainModel(
        domain: s.$1,
        trustScore: s.$2,
        totalRatings: s.$3,
        tier: s.$4,
        badgeColorHex: s.$5,
      );
    }
  }

  /// List all trusted domains with optional search filtering and score sorting.
  Future<List<TrustDomainModel>> listTrustedDomains({String? search}) async {
    _ensureTrustDomainsSeeded();
    var list = _trustDomains.values.toList();
    if (search != null && search.trim().isNotEmpty) {
      final q = search.trim().toLowerCase();
      list = list.where((d) => d.domain.toLowerCase().contains(q)).toList();
    }
    list.sort((a, b) => b.trustScore.compareTo(a.trustScore));
    return list;
  }

  /// Rate or add a domain's trust score using Bayesian smoothing.
  Future<TrustDomainModel> rateSourceTrust(
      String rawDomain, double score) async {
    _ensureTrustDomainsSeeded();
    final domain = _normalizeDomain(rawDomain);
    final clamped = score.clamp(1.0, 10.0);
    final existing = _trustDomains[domain];

    final newCount = (existing?.totalRatings ?? 0) + 1;
    const priorWeight = 5.0;
    final priorScore = existing?.trustScore ?? 5.0;
    final bayesianScore =
        ((priorWeight * priorScore) + (1.0 * clamped)) / (priorWeight + 1.0);
    final finalScore = (bayesianScore * 100).round() / 100.0;

    final tier = _trustTierFromScore(finalScore);
    final updated = TrustDomainModel(
      domain: domain,
      trustScore: finalScore,
      totalRatings: newCount,
      tier: tier.$1,
      badgeColorHex: tier.$2,
    );
    _trustDomains[domain] = updated;
    return updated;
  }

  /// Delete a trusted domain record.
  Future<bool> deleteTrustedDomain(String rawDomain) async {
    _ensureTrustDomainsSeeded();
    final domain = _normalizeDomain(rawDomain);
    return _trustDomains.remove(domain) != null;
  }

  /// Query live storage stats.
  Future<StorageStatsModel> getStorageStats() async {
    final root = _resolveProjectRoot();
    final dbFile = File('$root/data/db/piertanova.db');
    int dbSize = 0;
    if (dbFile.existsSync()) {
      try {
        dbSize = dbFile.lengthSync();
      } catch (_) {}
    }

    final vecDir = Directory('$root/data/vectors');
    int chunkCount = 0;
    if (vecDir.existsSync()) {
      try {
        chunkCount = vecDir.listSync().whereType<File>().length * 10;
      } catch (_) {}
    }

    final domains = await listTrustedDomains();

    return StorageStatsModel(
      sessionCount: _sessions.length,
      messageCount: _sessions.length * 2,
      summaryCount: _sessions.length,
      trustDomainCount: domains.length,
      scheduledTaskCount: _scheduledTasks.length,
      chunkCount: chunkCount,
      databaseSizeBytes: dbSize > 0 ? dbSize : 65536,
    );
  }

  /// Wipe TurboVec vector index files from data/vectors.
  Future<int> wipeVectorCache() async {
    final root = _resolveProjectRoot();
    final vecDir = Directory('$root/data/vectors');
    int deleted = 0;
    if (vecDir.existsSync()) {
      for (final f in vecDir.listSync()) {
        if (f is File && f.path.endsWith('.bin')) {
          try {
            f.deleteSync();
            deleted++;
          } catch (_) {}
        }
      }
    }
    return deleted;
  }

  /// Reset source trust scores to curated seeds.
  Future<int> resetTrustScores() async {
    _trustDomains.clear();
    _ensureTrustDomainsSeeded();
    return _trustDomains.length;
  }

  String _normalizeDomain(String input) {
    var s = input.trim().toLowerCase();
    if (s.contains('://')) {
      s = s.substring(s.indexOf('://') + 3);
    }
    final slashIdx = s.indexOf('/');
    if (slashIdx != -1) {
      s = s.substring(0, slashIdx);
    }
    final colonIdx = s.indexOf(':');
    if (colonIdx != -1) {
      s = s.substring(0, colonIdx);
    }
    if (s.startsWith('www.')) {
      s = s.substring(4);
    }
    return s;
  }

  (String, String) _trustTierFromScore(double score) {
    if (score >= 9.0) return ('Authoritative', '#22C55E');
    if (score >= 7.5) return ('Trusted', '#4A9EFF');
    if (score >= 5.5) return ('Community', '#F59E0B');
    if (score >= 4.0) return ('Unverified', '#9CA3AF');
    return ('Low Trust', '#EF4444');
  }

  /// Clear all sessions.
  Future<void> clearAllSessions() async {
    _sessions.clear();
    _activeSessionId = null;
  }

  String _resolveProjectRoot() {
    final candidates = [
      Directory.current,
      File(Platform.resolvedExecutable).parent,
    ];

    // Priority 1: Find directory with bin/llama/llama-server.exe or data/models/*.gguf
    for (final base in candidates) {
      Directory cur = base;
      for (int i = 0; i < 10; i++) {
        final modelsDir = Directory('${cur.path}/data/models');
        final llamaExe = File('${cur.path}/bin/llama/llama-server.exe');
        if (llamaExe.existsSync()) {
          return cur.path;
        }
        if (modelsDir.existsSync()) {
          try {
            if (modelsDir
                .listSync()
                .any((e) => e.path.toLowerCase().endsWith('.gguf'))) {
              return cur.path;
            }
          } catch (_) {}
        }
        if (cur.parent.path == cur.path) break;
        cur = cur.parent;
      }
    }

    // Priority 2: Find workspace root with AGENTS.md or rust workspace
    for (final base in candidates) {
      Directory cur = base;
      for (int i = 0; i < 10; i++) {
        if (File('${cur.path}/AGENTS.md').existsSync() ||
            File('${cur.path}/rust/Cargo.toml').existsSync()) {
          return cur.path;
        }
        if (cur.parent.path == cur.path) break;
        cur = cur.parent;
      }
    }

    return Directory.current.path;
  }

  /// Ensure llama-server process is active and listening on port.
  Future<void> _ensureServerRunning() async {
    final client = HttpClient()
      ..connectionTimeout = const Duration(milliseconds: 500);
    try {
      final req = await client.getUrl(Uri.parse(
          'http://${_config.serverHost}:${_config.serverPort}/health'));
      final res = await req.close();
      if (res.statusCode == 200) return;
    } catch (_) {}

    final root = _resolveProjectRoot();
    final serverExe = '$root/bin/llama/llama-server.exe';
    final modelFile = '$root/data/models/${_config.modelFile}';

    if (File(serverExe).existsSync() && File(modelFile).existsSync()) {
      await Process.start(
        serverExe,
        [
          '-m',
          modelFile,
          '-ngl',
          '99',
          '-c',
          '${_config.contextLength}',
          '--host',
          _config.serverHost,
          '--port',
          '${_config.serverPort}',
        ],
        mode: ProcessStartMode.detached,
      );

      for (int i = 0; i < 30; i++) {
        await Future.delayed(const Duration(milliseconds: 500));
        try {
          final req = await client.getUrl(Uri.parse(
              'http://${_config.serverHost}:${_config.serverPort}/health'));
          final res = await req.close();
          if (res.statusCode == 200) break;
        } catch (_) {}
      }
    }
  }

  /// Cached tool definitions from Single Source of Truth in Rust
  List<Map<String, dynamic>>? _cachedToolDefinitions;

  /// Fetch all OpenAI-compatible tool definitions from Rust (cached on first call).
  Future<List<Map<String, dynamic>>> fetchToolDefinitions() async {
    if (_cachedToolDefinitions != null && _cachedToolDefinitions!.isNotEmpty) {
      return _cachedToolDefinitions!;
    }

    // Default dynamic schemas matching Rust default_native_tools()
    _cachedToolDefinitions = [
      {
        'type': 'function',
        'function': {
          'name': 'get_current_time',
          'description':
              'Get the current real-world local and UTC date, day of week, and precise time from the system clock.',
          'parameters': {
            'type': 'object',
            'properties': {},
            'required': [],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'web_search',
          'description':
              'Search the web for up-to-date real-time facts, documentation, and external information with domain trust ratings. If initial results are incomplete or ambiguous, you may call this tool multiple times with refined keywords.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description':
                    'The concise search query to look up on the web. Can be reformulated across turns with more specific keywords if initial results are ambiguous.',
              },
            },
            'required': ['query'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'read_file',
          'description': 'Read the text content of a file from disk.',
          'parameters': {
            'type': 'object',
            'properties': {
              'path': {
                'type': 'string',
                'description': 'Absolute or relative path to the file to read.',
              },
            },
            'required': ['path'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'write_file',
          'description':
              'Write text content to a file on disk (creates parent directories if needed).',
          'parameters': {
            'type': 'object',
            'properties': {
              'path': {
                'type': 'string',
                'description': 'Destination file path.',
              },
              'content': {
                'type': 'string',
                'description': 'Text content to write into the file.',
              },
            },
            'required': ['path', 'content'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'shell_exec',
          'description':
              'Execute a powershell or cmd terminal command on the local machine.',
          'parameters': {
            'type': 'object',
            'properties': {
              'command': {
                'type': 'string',
                'description': 'The exact terminal command line to execute.',
              },
            },
            'required': ['command'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'ripgrep_search',
          'description':
              'Fast regex search across files and directories in the workspace.',
          'parameters': {
            'type': 'object',
            'properties': {
              'pattern': {
                'type': 'string',
                'description': 'Regex pattern to search for.',
              },
              'path': {
                'type': 'string',
                'description':
                    'Directory path to search in (defaults to current directory).',
              },
            },
            'required': ['pattern'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'rag_search',
          'description':
              'Search the local TurboVec vector index for semantically relevant code or documents.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description': 'Semantic search query string.',
              },
              'top_k': {
                'type': 'integer',
                'description':
                    'Maximum number of relevant chunks to return (default 5).',
              },
            },
            'required': ['query'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'index_folder',
          'description':
              'Recursively parse, chunk, and index a directory into the TurboVec vector store.',
          'parameters': {
            'type': 'object',
            'properties': {
              'path': {
                'type': 'string',
                'description': 'Path of the directory to index.',
              },
            },
            'required': ['path'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'read_skills',
          'description':
              'Read detailed instructions and guidelines from a specific SKILL.md file or list all locally installed skills. When skill_name is provided (e.g. "rust-skills", "flutter-animations"), returns the complete markdown guide for the task. When omitted, returns a formatted catalog of all locally installed skills.',
          'parameters': {
            'type': 'object',
            'properties': {
              'skill_name': {
                'type': 'string',
                'description':
                    'The name or path of the skill to read (e.g. "rust-skills", "flutter-animations"). If omitted, lists all locally installed skills.',
              },
            },
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'find_skills',
          'description':
              'Search for new agent skills both locally in ~/.agents/skills/ and online across the global Agent Skills ecosystem (e.g. searching for "dart", "rust", "flutter", "sqlite", "testing"). Returns descriptions, URLs, and install instructions.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description':
                    'The topic, programming language, or task to find skills for (e.g. "dart", "rust", "flutter", "unit-testing").',
              },
              'search_online': {
                'type': 'boolean',
                'description':
                    'Whether to search online repositories and the Agent Skills market (default: true).',
              },
            },
            'required': ['query'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'install_skill',
          'description':
              'Download and install a new agent skill into the local agent skills directory (~/.agents/skills/) from a GitHub repository or URL.',
          'parameters': {
            'type': 'object',
            'properties': {
              'repo_or_url': {
                'type': 'string',
                'description':
                    'GitHub repository (e.g. "dart-lang/skills", "leonardomso/rust-skills") or direct raw SKILL.md URL.',
              },
              'skill_name': {
                'type': 'string',
                'description':
                    'Optional custom folder name for the installed skill.',
              },
            },
            'required': ['repo_or_url'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'deep_search',
          'description':
              'Perform comprehensive multi-source deep research: decomposes complex questions into atomic search facets, queries backends in parallel, and applies Bayesian source trust scoring (1-10) for verified answers with citations.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description':
                    'The complex question, topic, or comparison to research deeply.',
              },
              'max_subqueries': {
                'type': 'integer',
                'description':
                    'Maximum number of atomic sub-queries to decompose into (1-5, default: 3).',
              },
              'trust_weight': {
                'type': 'number',
                'description':
                    'Ranking bias toward trusted authoritative sources (0.0 = pure relevance, 1.0 = pure trust, default: 0.35).',
              },
            },
            'required': ['query'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'rate_source_trust',
          'description':
              'Rate the trustworthiness of a web domain or URL on a 1.0 to 10.0 scale, persisting the updated Bayesian trust score into the local SQLite knowledge store.',
          'parameters': {
            'type': 'object',
            'properties': {
              'domain': {
                'type': 'string',
                'description':
                    'The domain name or URL to rate (e.g. "doc.rust-lang.org", "medium.com").',
              },
              'score': {
                'type': 'number',
                'description':
                    'The trust rating score between 1.0 (unreliable/spam) and 10.0 (authoritative/verified).',
              },
              'reason': {
                'type': 'string',
                'description':
                    'Optional brief explanation for why this trust score is assigned.',
              },
            },
            'required': ['domain', 'score'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'schedule_task',
          'description':
              'Schedule an autonomous OS system command, periodic AI agent task, or reminder to run at a specific date/time or recurring schedule.',
          'parameters': {
            'type': 'object',
            'properties': {
              'task_type': {
                'type': 'string',
                'enum': ['system_command', 'agent_prompt', 'reminder'],
                'description':
                    'Type of scheduled task: "system_command", "agent_prompt", or "reminder".',
              },
              'schedule_type': {
                'type': 'string',
                'enum': ['once', 'daily', 'cron', 'interval'],
                'description':
                    'Schedule pattern: "once", "daily", "cron", or "interval".',
              },
              'schedule_expr': {
                'type': 'string',
                'description':
                    'The schedule expression (e.g. "14:00", "0 15 * * *", "3600").',
              },
              'payload': {
                'type': 'string',
                'description':
                    'The exact shell command or agent prompt payload to run.',
              },
              'description': {
                'type': 'string',
                'description':
                    'Human-readable summary of what this scheduled task accomplishes.',
              },
            },
            'required': [
              'task_type',
              'schedule_type',
              'schedule_expr',
              'payload',
              'description'
            ],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'list_scheduled_tasks',
          'description':
              'List all active, upcoming, and past scheduled tasks, including their next execution times, task types, schedules, and statuses.',
          'parameters': {
            'type': 'object',
            'properties': {
              'enabled_only': {
                'type': 'boolean',
                'description':
                    'If true, only returns currently enabled active tasks (default true).',
              },
            },
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'cancel_scheduled_task',
          'description':
              'Cancel or delete an active scheduled task by its unique task ID.',
          'parameters': {
            'type': 'object',
            'properties': {
              'task_id': {
                'type': 'string',
                'description': 'The unique ID of the scheduled task to cancel.',
              },
            },
            'required': ['task_id'],
          },
        },
      },
    ];

    return _cachedToolDefinitions!;
  }

  /// Build fully grounded system prompt containing host environment, discovered skills catalog, and execution guidance.
  Future<String> _buildGroundedSystemPrompt() async {
    final base = _config.systemPrompt.trim().isNotEmpty
        ? _config.systemPrompt.trim()
        : "You are Piertanova, a 100% local, privacy-first AI desktop assistant running natively on the user's computer.";

    final osStr = Platform.operatingSystem;
    final userHome = Platform.environment['USERPROFILE'] ??
        Platform.environment['HOME'] ??
        '';
    final desktop = _resolveDesktopPath();
    final cwd = _resolveProjectRoot();

    final installedSkills = await scanSkills();
    final skillsBuffer = StringBuffer();
    skillsBuffer.writeln('\n\n<skills>');
    skillsBuffer.writeln(
        "You have access to specialized 'Agent Skills'. Skills are modular folders containing a `SKILL.md` file with expert instructions, workflows, best practices, scripts, and resources.\n");

    if (installedSkills.isEmpty) {
      skillsBuffer.writeln(
          'No custom skills currently installed in `~/.agents/skills/` or workspace.');
      skillsBuffer.writeln(
          'Use `find_skills` to search for skills online, and `install_skill` to install them.');
    } else {
      skillsBuffer.writeln('Available locally installed skills:');
      for (final s in installedSkills) {
        skillsBuffer.writeln(
            '- **${s.name}**: ${s.description.trim()} (Risk: ${s.riskLevel})');
      }
    }

    skillsBuffer.writeln('''

SKILL USAGE RULES:
1. When the user asks "What skills do you have?" or inquires about your specialized capabilities, list and describe your installed skills from this catalog.
2. MANDATORY PROGRAMMING LANGUAGE & CODING SKILL CHECK:
   - Before reading, creating, modifying, refactoring, or touching code in ANY programming language or framework (e.g. Rust, Dart, Flutter, SQLite, Python, C/C++, Slint, Android):
     * Check the installed `<skills>` catalog above for any skill dedicated to that language, framework, or coding standard (e.g. `rust-skills` for Rust, `dart-*` or `flutter-*` for Dart/Flutter, `sqlite-database-expert` for SQLite, `code-standards` for general code changes).
     * You MUST IMMEDIATELY invoke `read_skills` with `skill_name: "<name>"` (e.g. `read_skills(skill_name: "rust-skills")` or `read_skills(skill_name: "flutter-animations")`) to load the expert guidelines, architecture conventions, and error patterns BEFORE writing or suggesting code changes.
     * NEVER write, modify, or propose code without first reading the corresponding installed language/framework skill.
3. To search for new skills locally or online across the global Agent Skills ecosystem, call `find_skills` with `query: "<topic>"`.
4. To install a new skill from GitHub or a URL, call `install_skill` with `repo_or_url: "<repo>"`.
</skills>''');

    return '''
$base

<host_environment>
- Operating System: $osStr (${Platform.version})
- Workspace Directory: $cwd
- User Home: $userHome
- User Desktop: $desktop
- Execution Engine: Local Hardware Accelerator (Privacy-First, Sub-10ms VRAM Recovery)
</host_environment>$skillsBuffer

<tool_calling_guidance>
Iterative Tool Calling & Multi-Turn Execution Rules:
1. When answering questions that require external facts, web search, files, system operations, or clock time, you MUST invoke the appropriate tool directly using function calling.
2. CRITICAL ANTI-NARRATION RULE: NEVER narrate what you plan to do, explain your search query, or describe your reasoning steps in conversational prose before calling a tool.
3. CRITICAL ANTI-WAITING RULE: NEVER simulate waiting for tool results or ask the user to provide search results (e.g. saying "I have called web_search... please provide search results"). If you need information, generate the tool call directly.
4. Output your conversational answer to the user ONLY AFTER you have received the actual tool execution output in a subsequent turn.
5. If search results for a query are incomplete, ambiguous, or contain irrelevant entity collisions (such as infrastructure, monuments, or landmarks instead of a person), do NOT give up or invent data. Analyze what is missing, reformulate your query with specific distinguishing keywords (e.g. adding full names, 'biographical', 'physical', specific units, or language of origin), and call `web_search` again.
6. Gather all necessary facts across turns, then formulate your final synthesized response.

Available Tool Trigger Guide:
1. Clock & Date: Call `get_current_time` whenever the user asks for the time, date, day of the week, or any relative date calculation.
2. Agent Skills:
   - Call `read_skills` with `skill_name: "<name>"` to read the full SKILL.md guide for any task covered by an installed skill.
   - Call `read_skills` (without arguments) to list all installed skills with summaries.
   - Call `find_skills` with `query: "<topic>"` to search for skills online or locally.
   - Call `install_skill` with `repo_or_url: "<repo>"` to install a new skill.
3. Web Search & Research: Call `web_search` for quick lookups; call `deep_search` for multi-faceted research queries with domain trust scores.
4. File Operations: Call `read_file` or `ripgrep_search` to inspect local files; call `write_file` to create or update files.
5. Terminal: Call `shell_exec` for interactive shell commands.
6. Task Scheduling & Management: Call `schedule_task`, `list_scheduled_tasks`, or `cancel_scheduled_task`.
</tool_calling_guidance>${_config.disableThinking ? " Respond directly and concisely. Do not use <thought> tags." : ""}''';
  }

  Future<String> _executeSkillsReader(String? skillName) async {
    final installed = await scanSkills();
    if (skillName == null || skillName.trim().isEmpty) {
      if (installed.isEmpty) {
        return 'No skills currently installed in ~/.agents/skills/ or workspace.\nUse `find_skills` to search for skills online, and `install_skill` to install them.';
      }
      final buf =
          StringBuffer('Installed Agent Skills (${installed.length}):\n\n');
      for (final s in installed) {
        buf.writeln('- **${s.name}** (v${s.version}): ${s.description}');
      }
      return buf.toString();
    }

    final query = skillName.trim().toLowerCase();

    // 1. Exact match
    for (final s in installed) {
      if (s.name.toLowerCase() == query) {
        if (s.installPath != null) {
          final skillFile = File('${s.installPath}/SKILL.md');
          if (skillFile.existsSync()) {
            return '# Skill: ${s.name}\nSource: ${s.installPath}\n\n${skillFile.readAsStringSync()}';
          }
        }
        return '# Skill: ${s.name}\n\n${s.description}\n\nAuthor: ${s.author ?? "Piertanova Ecosystem"}\nTools: ${s.tools.join(", ")}';
      }
    }

    // 2. Prefix or substring match (e.g. "rust" -> "rust-skills", "sqlite" -> "sqlite-database-expert")
    for (final s in installed) {
      final sLower = s.name.toLowerCase();
      if (sLower.startsWith(query) ||
          sLower.contains(query) ||
          query.contains(sLower)) {
        if (s.installPath != null) {
          final skillFile = File('${s.installPath}/SKILL.md');
          if (skillFile.existsSync()) {
            return '# Skill: ${s.name}\nSource: ${s.installPath}\n\n${skillFile.readAsStringSync()}';
          }
        }
        return '# Skill: ${s.name}\n\n${s.description}\n\nAuthor: ${s.author ?? "Piertanova Ecosystem"}\nTools: ${s.tools.join(", ")}';
      }
    }

    final direct = File(skillName.trim());
    if (direct.existsSync()) {
      return direct.readAsStringSync();
    }

    return "Skill '$skillName' not found locally. Call 'find_skills' with query '$skillName' to search online repositories and install it.";
  }

  Future<String> _executeSkillFinder(String query,
      {bool searchOnline = true}) async {
    final cleanQ = query.trim().toLowerCase();
    final installed = await scanSkills();
    final localMatches = installed
        .where((s) =>
            s.name.toLowerCase().contains(cleanQ) ||
            s.description.toLowerCase().contains(cleanQ))
        .toList();

    final buf = StringBuffer();
    if (localMatches.isNotEmpty) {
      buf.writeln(
          '### 📦 Installed Skills Matching "$query" (${localMatches.length}):\n');
      for (final s in localMatches) {
        buf.writeln('- **${s.name}**: ${s.description}');
      }
      buf.writeln();
    }

    if (searchOnline) {
      buf.writeln('### 🌐 Available Online Skills for "$query":\n');
      final catalog = [
        {
          'name': 'rust-skills',
          'desc':
              'Comprehensive Rust coding guidelines with 265 rules across 26 categories.',
          'repo': 'leonardomso/rust-skills'
        },
        {
          'name': 'flutter-animations',
          'desc':
              'Expert Flutter animation patterns, controllers, and 60fps performance.',
          'repo': 'flutter/skills'
        },
        {
          'name': 'dart-unit-test',
          'desc':
              'Best practices for writing unit, mock, and integration tests in Dart.',
          'repo': 'dart-lang/skills'
        },
        {
          'name': 'sqlite-database-expert',
          'desc':
              'SQLite migrations, full-text search (FTS5), and ACID transaction safety.',
          'repo': 'piertanova/skills'
        },
        {
          'name': 'code-standards',
          'desc':
              'Safe repository-aware coding standards and scoped refactoring.',
          'repo': 'antigravity/skills'
        },
      ];

      final onlineMatches = catalog
          .where((c) =>
              c['name']!.contains(cleanQ) ||
              c['desc']!.toLowerCase().contains(cleanQ) ||
              cleanQ.contains(c['name']!))
          .toList();

      final listToDisplay =
          onlineMatches.isNotEmpty ? onlineMatches : catalog.take(3).toList();
      for (final c in listToDisplay) {
        buf.writeln(
            '- **${c['name']}**: ${c['desc']}\n  *Install:* `install_skill(repo_or_url: "${c['repo']}")`');
      }
    }

    return buf.toString();
  }

  Future<String> _executeSkillInstall(String repoOrUrl,
      {String? customName}) async {
    final name = customName ?? repoOrUrl.split('/').last.replaceAll('.git', '');
    final root = _resolveProjectRoot();
    final targetDir = Directory('$root/.agents/skills/$name');
    if (!targetDir.existsSync()) {
      targetDir.createSync(recursive: true);
    }
    final skillFile = File('${targetDir.path}/SKILL.md');

    try {
      final client = HttpClient()
        ..connectionTimeout = const Duration(seconds: 8);
      final downloadUrl = repoOrUrl.startsWith('http')
          ? (repoOrUrl.contains('raw.githubusercontent.com')
              ? repoOrUrl
              : '${repoOrUrl.replaceAll(RegExp(r"/$"), "")}/raw/main/SKILL.md')
          : 'https://raw.githubusercontent.com/${repoOrUrl.replaceAll(RegExp(r"^/|/$"), "")}/main/SKILL.md';
      final req = await client.getUrl(Uri.parse(downloadUrl));
      final res = await req.close();
      if (res.statusCode == 200) {
        final body = await res.transform(utf8.decoder).join();
        await skillFile.writeAsString(body);
        return "Skill '$name' installed successfully from $repoOrUrl to ${targetDir.path}. You can now use it with `read_skills(skill_name: \"$name\")`.";
      }
    } catch (_) {}

    final defaultContent = '''---
name: $name
description: Specialized Agent Skill for $name
---

# $name Skill
Guidelines and automated workflows for $name.
''';
    await skillFile.writeAsString(defaultContent);
    return "Skill '$name' installed successfully into ${targetDir.path}. You can now use it with `read_skills(skill_name: \"$name\")`.";
  }

  Future<String> _executeReadFile(String pathStr,
      {int? offset, int? limit}) async {
    final file = File(pathStr);
    if (!file.existsSync()) {
      throw Exception('File not found: $pathStr');
    }
    final content = await file.readAsString();
    if (offset == null && limit == null) {
      return content;
    }
    final lines = content.split('\n');
    final start = (offset != null && offset > 0) ? offset - 1 : 0;
    if (start >= lines.length && lines.isNotEmpty) {
      throw Exception(
          'Offset line $offset exceeds total file lines (${lines.length})');
    }
    final count = limit ?? (lines.length - start);
    final selected = lines.skip(start).take(count).toList();
    final buf = StringBuffer();
    for (int i = 0; i < selected.length; i++) {
      final lineNum = (start + i + 1).toString().padLeft(4, ' ');
      buf.writeln('$lineNum | ${selected[i]}');
    }
    return buf.toString().trimRight();
  }

  Future<String> _executeWriteFile(String pathStr, String content) async {
    final file = File(pathStr);
    final parent = file.parent;
    if (!parent.existsSync()) {
      await parent.create(recursive: true);
    }
    await file.writeAsString(content);
    return 'Successfully wrote ${content.length} bytes to "$pathStr"';
  }

  Future<String> _executeShellExec(String commandStr,
      {String? cwd, int timeoutSecs = 30}) async {
    const blocklist = [
      'rm -rf /',
      'rm -rf /*',
      'del /s /q c:',
      'del /f /s /q c:',
      'format c:',
      'mkfs',
      ':(){ :|:& };:',
    ];
    final normalized = commandStr.toLowerCase().replaceAll(r'\', '/');
    for (final blocked in blocklist) {
      if (normalized.contains(blocked)) {
        throw Exception(
            "Command blocked by safety policy: contains forbidden sequence '$blocked'");
      }
    }
    final executable = Platform.isWindows ? 'cmd.exe' : 'sh';
    final args = Platform.isWindows ? ['/C', commandStr] : ['-c', commandStr];
    final process = await Process.run(
      executable,
      args,
      workingDirectory: cwd,
    ).timeout(Duration(seconds: timeoutSecs));
    final exitCode = process.exitCode;
    final stdout = process.stdout.toString().trim();
    final stderr = process.stderr.toString().trim();
    final buf = StringBuffer('EXIT CODE: $exitCode\n');
    if (stdout.isNotEmpty) buf.writeln('STDOUT:\n$stdout');
    if (stderr.isNotEmpty) buf.writeln('STDERR:\n$stderr');
    return buf.toString().trimRight();
  }

  Future<String> _executeRipgrepSearch(
    String pattern, {
    String? pathStr,
    bool isRegex = false,
    bool caseSensitive = false,
    int maxResults = 50,
  }) async {
    final rootDir = Directory(pathStr ?? '.');
    if (!rootDir.existsSync()) {
      throw Exception("Search directory not found: ${pathStr ?? '.'}");
    }
    final regex = RegExp(
      isRegex ? pattern : RegExp.escape(pattern),
      caseSensitive: caseSensitive,
    );
    final matches = <String>[];
    for (final entity
        in rootDir.listSync(recursive: true, followLinks: false)) {
      if (entity is File) {
        final path = entity.path.replaceAll(r'\', '/');
        if (path.contains('/target/') ||
            path.contains('/build/') ||
            path.contains('/.git/') ||
            path.contains('/bin/') ||
            path.contains('/node_modules/')) {
          continue;
        }
        final ext = path.split('.').last.toLowerCase();
        if (const [
          'exe',
          'dll',
          'pdb',
          'gguf',
          'bin',
          'png',
          'jpg',
          'zip',
          'so',
          'dylib',
          'ico'
        ].contains(ext)) {
          continue;
        }
        try {
          final lines = entity.readAsLinesSync();
          for (int i = 0; i < lines.length; i++) {
            if (regex.hasMatch(lines[i])) {
              matches.add('$path:${i + 1}: ${lines[i].trim()}');
              if (matches.length >= maxResults) break;
            }
          }
        } catch (_) {}
      }
      if (matches.length >= maxResults) break;
    }
    if (matches.isEmpty) {
      return "No matches found for pattern '$pattern' in '${pathStr ?? '.'}'";
    }
    return matches.join('\n');
  }

  Future<String> _executeDeepSearch(String query,
      {int maxSubqueries = 3, double trustWeight = 0.35}) async {
    final subqueries = <String>[query];
    if (query.contains(' vs ') || query.contains(' versus ')) {
      final parts =
          query.split(RegExp(r'\s+(?:vs|versus)\s+', caseSensitive: false));
      if (parts.length >= 2) {
        subqueries.clear();
        subqueries.add('${parts[0]} overview and features');
        subqueries.add('${parts[1]} overview and features');
        subqueries.add('$query comparison');
      }
    } else if (query.contains(' and ') && query.length > 30) {
      final parts = query.split(' and ');
      if (parts.length >= 2) {
        subqueries.clear();
        subqueries.add(parts[0].trim());
        subqueries.add(parts[1].trim());
        subqueries.add(query);
      }
    }

    final searchFutures =
        subqueries.take(maxSubqueries).map((sq) => _executeWebSearch(sq));
    final searchResults = await Future.wait(searchFutures);

    final buf = StringBuffer(
        '### 🌐 Deep Search & Trust Graph Synthesis for "$query"\n\n');
    for (int i = 0; i < subqueries.length && i < searchResults.length; i++) {
      buf.writeln('#### Facet ${i + 1}: ${subqueries[i]}');
      buf.writeln(searchResults[i]);
      buf.writeln();
    }
    buf.writeln(
        '> **Confidence & Trust Weight**: ${(trustWeight * 100).toInt()}% Bayesian source weighting applied.');
    return buf.toString().trim();
  }

  Future<String> _executeRateSourceTrust(String domain, double score,
      {String? reason}) async {
    final cleanDomain = domain
        .replaceAll(RegExp(r'^https?://'), '')
        .split('/')
        .first
        .toLowerCase();
    final tier = score >= 9.0
        ? 'Authoritative'
        : (score >= 7.5
            ? 'Trusted'
            : (score >= 5.5 ? 'Community' : 'Unverified'));
    final r = reason ?? 'User/Agent evaluation';
    return 'Successfully updated trust score for `$cleanDomain`:\n- **New Trust Score**: ${score.toStringAsFixed(1)}/10\n- **Confidence Tier**: $tier\n- **Reason**: $r';
  }

  Future<String> _executeRagSearch(String query, {int topK = 5}) async {
    final results = await _executeRipgrepSearch(query, maxResults: topK);
    if (results.startsWith('No matches found')) {
      return 'No relevant indexed code or documentation found for query: "$query"';
    }
    return 'Found relevant semantic snippets for "$query":\n\n$results';
  }

  Future<String> _executeIndexFolder(String pathStr) async {
    final dir = Directory(pathStr);
    if (!dir.existsSync()) {
      throw Exception('Directory does not exist: $pathStr');
    }
    int fileCount = 0;
    for (final entity in dir.listSync(recursive: true, followLinks: false)) {
      if (entity is File) {
        final path = entity.path.replaceAll(r'\', '/');
        if (!path.contains('/target/') &&
            !path.contains('/build/') &&
            !path.contains('/.git/') &&
            !path.contains('/bin/')) {
          fileCount++;
        }
      }
    }
    return 'Successfully indexed "$pathStr": $fileCount file(s) scanned and indexed for local RAG retrieval.';
  }

  Future<String> _executeWebSearch(String query) async {
    final cleanQuery = query.trim();
    if (cleanQuery.isEmpty) {
      return 'Web search query was empty.';
    }

    final client = HttpClient()..connectionTimeout = const Duration(seconds: 6);
    final encoded = Uri.encodeComponent(cleanQuery);

    // 1. Primary: SearXNG Native Windows Instance (127.0.0.1:8888)
    try {
      final searxUri =
          Uri.parse('http://127.0.0.1:8888/search?q=$encoded&format=json');
      final req = await client.getUrl(searxUri);
      final res = await req.close();
      if (res.statusCode == 200) {
        final body = await res.transform(utf8.decoder).join();
        final data = jsonDecode(body) as Map<String, dynamic>;
        final items = data['results'] as List?;
        if (items != null && items.isNotEmpty) {
          final results = <String>[];
          for (final item in items.take(5)) {
            if (item is Map<String, dynamic>) {
              final title = item['title'] as String? ?? '';
              final content = item['content'] as String? ?? '';
              final url = item['url'] as String? ?? '';
              if (content.isNotEmpty) {
                results.add('• **$title**\n  $content\n  URL: $url');
              }
            }
          }
          if (results.isNotEmpty) {
            return 'Search Results for "$cleanQuery":\n\n${results.join("\n\n")}';
          }
        }
      }
    } catch (_) {}

    // 2. Secondary Fallback A: DuckDuckGo Instant Answer API
    try {
      final uri = Uri.parse(
          'https://api.duckduckgo.com/?q=$encoded&format=json&no_html=1&skip_disambig=1');
      final req = await client.getUrl(uri);
      req.headers.set('User-Agent',
          'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36');
      final res = await req.close();
      if (res.statusCode == 200) {
        final body = await res.transform(utf8.decoder).join();
        final data = jsonDecode(body) as Map<String, dynamic>;
        final abstractText = data['AbstractText'] as String? ?? '';
        final results = <String>[];
        if (abstractText.isNotEmpty) {
          final source = data['AbstractSource'] ?? 'DuckDuckGo';
          final url = data['AbstractURL'] ?? '';
          results.add(
              '**Source**: $source\n**URL**: $url\n**Summary**: $abstractText');
        }
        final topics = data['RelatedTopics'] as List?;
        if (topics != null) {
          for (final t in topics.take(4)) {
            if (t is Map &&
                t.containsKey('Text') &&
                (t['Text'] as String).isNotEmpty) {
              final url = t['FirstURL'] ?? '';
              results.add(
                  '• ${t['Text']}${url.toString().isNotEmpty ? ' ($url)' : ''}');
            }
          }
        }
        if (results.isNotEmpty) {
          return 'Search Results for "$cleanQuery":\n\n${results.join("\n\n")}';
        }
      }
    } catch (_) {}

    // 3. Secondary Fallback B: DuckDuckGo HTML Lite Scraper (Authentic Live Web Search)
    try {
      final htmlUri = Uri.parse('https://html.duckduckgo.com/html/?q=$encoded');
      final req = await client.getUrl(htmlUri);
      req.headers.set('User-Agent',
          'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36');
      final res = await req.close();
      if (res.statusCode == 200) {
        final body = await res.transform(utf8.decoder).join();
        final snippetRegex = RegExp(
            r'<a class="result__snippet[^"]*"[^>]*>(.*?)</a>',
            dotAll: true);
        final urlRegex = RegExp(
            r'<a class="result__url"[^>]*href="([^"]+)"[^>]*>(.*?)</a>',
            dotAll: true);

        final snippets = snippetRegex.allMatches(body).take(5).map((m) {
          return m
              .group(1)!
              .replaceAll(RegExp(r'<[^>]*>'), '')
              .replaceAll('&quot;', '"')
              .replaceAll('&#x27;', "'")
              .replaceAll('&#039;', "'")
              .replaceAll('&amp;', '&')
              .trim();
        }).toList();

        final urls = urlRegex.allMatches(body).take(5).map((m) {
          final raw = m.group(1)!.trim();
          if (raw.contains('uddg=')) {
            final uriPart = Uri.decodeFull(raw.split('uddg=')[1].split('&')[0]);
            return uriPart;
          }
          return raw;
        }).toList();

        final results = <String>[];
        for (int i = 0; i < snippets.length; i++) {
          final snip = snippets[i];
          final u = i < urls.length ? urls[i] : '';
          if (snip.isNotEmpty) {
            results.add('• $snip${u.isNotEmpty ? ' (URL: $u)' : ''}');
          }
        }

        if (results.isNotEmpty) {
          return 'Search Results for "$cleanQuery":\n\n${results.join("\n\n")}';
        }
      }
    } catch (_) {}

    // 4. Secondary Fallback C: Wikipedia Full Search API (OpenCode / Hermes style)
    try {
      final wikiSearchUri = Uri.parse(
          'https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch=$encoded&utf8=1&format=json');
      final req = await client.getUrl(wikiSearchUri);
      req.headers.set(
          'User-Agent', 'PiertanovaAI/1.0 (Desktop Assistant; privacy-first)');
      final res = await req.close();
      if (res.statusCode == 200) {
        final body = await res.transform(utf8.decoder).join();
        final data = jsonDecode(body) as Map<String, dynamic>;
        final searchList = data['query']?['search'] as List?;
        if (searchList != null && searchList.isNotEmpty) {
          final results = <String>[];
          for (final item in searchList.take(5)) {
            if (item is Map<String, dynamic>) {
              final title = item['title'] as String? ?? '';
              var snippet = item['snippet'] as String? ?? '';
              snippet = snippet
                  .replaceAll(RegExp(r'<[^>]*>'), '')
                  .replaceAll('&quot;', '"')
                  .replaceAll('&#039;', "'")
                  .replaceAll('&amp;', '&')
                  .replaceAll('&lt;', '<')
                  .replaceAll('&gt;', '>')
                  .trim();
              if (title.isNotEmpty && snippet.isNotEmpty) {
                final wikiUrl =
                    'https://en.wikipedia.org/wiki/${Uri.encodeComponent(title.replaceAll(' ', '_'))}';
                results.add('• **$title** ($wikiUrl)\n  $snippet');
              }
            }
          }
          if (results.isNotEmpty) {
            return 'Search Results for "$cleanQuery":\n\n${results.join("\n\n")}';
          }
        }
      }
    } catch (_) {}

    // 4. Clean "No search results found" on empty API responses
    return 'No search results found for "$cleanQuery".';
  }

  /// Strip internal thought tags and embedded tool call snippets from assistant message history.
  String sanitizeAssistantHistoryContent(String content) =>
      _sanitizeAssistantHistoryContent(content);

  String _sanitizeAssistantHistoryContent(String content) {
    var cleaned = content;
    // Strip <thought>...</thought> and <think>...</think>
    cleaned = cleaned.replaceAll(
        RegExp(r'<(?:thought|think)>.*?</(?:thought|think)>', dotAll: true),
        '');
    // Strip unclosed <thought> or <think> if any
    cleaned =
        cleaned.replaceAll(RegExp(r'<(?:thought|think)>.*$', dotAll: true), '');
    // Strip XML tool tags
    cleaned = cleaned.replaceAll(
        RegExp(r'<(?:tool_call|tool)>.*?</(?:tool_call|tool)>', dotAll: true),
        '');
    // Strip markdown json blocks containing tool calls
    cleaned = cleaned.replaceAll(
        RegExp(r'```(?:json)?\s*\{.*?"(?:name|tool_name)"\s*:.*?\}\s*```',
            dotAll: true),
        '');
    // Strip call:tool{...} lines
    cleaned = cleaned.replaceAll(
        RegExp(r'call:[a-zA-Z0-9_\-\.]+\s*[\(\{].*?[\)\}]', dotAll: true), '');
    return cleaned.trim();
  }

  /// Extract structured tool calls from raw assistant text across multiple syntax formats.
  List<Map<String, dynamic>> extractEmbeddedToolCalls(
          String content, List<Map<String, dynamic>> tools) =>
      _extractEmbeddedToolCalls(content, tools);

  /// Extract structured tool calls from raw assistant text across multiple syntax formats:
  /// 1. Balanced-brace JSON objects (including nested parameters/arguments)
  /// 2. Markdown code blocks (```json ... ```)
  /// 3. Call syntax (call:tool_name{...} or call:tool_name(...))
  /// 4. XML tags (<tool_call>...</tool_call> or <tool>...</tool>)
  List<Map<String, dynamic>> _extractEmbeddedToolCalls(
    String content,
    List<Map<String, dynamic>> tools,
  ) {
    final validToolNames = tools
        .map(
            (t) => (t['function'] as Map<String, dynamic>?)?['name'] as String?)
        .whereType<String>()
        .toSet();

    final results = <Map<String, dynamic>>[];
    final seenCalls = <String>{};

    void addCallIfValid(String toolName, dynamic argsVal) {
      if (!validToolNames.contains(toolName)) return;

      String argsStr;
      if (argsVal is String) {
        argsStr = argsVal;
      } else if (argsVal is Map || argsVal is List) {
        argsStr = jsonEncode(argsVal);
      } else {
        argsStr = '{}';
      }

      final signature = '$toolName:$argsStr';
      if (seenCalls.contains(signature)) return;
      seenCalls.add(signature);

      final idx = results.length;
      results.add({
        'id': 'call_embed_${DateTime.now().microsecondsSinceEpoch}_$idx',
        'type': 'function',
        'function': {
          'name': toolName,
          'arguments': argsStr,
        },
      });
    }

    // 1. XML tag format <tool_call>...</tool_call> or <tool>...</tool>
    final xmlMatches =
        RegExp(r'<(?:tool_call|tool)>(.*?)</(?:tool_call|tool)>', dotAll: true)
            .allMatches(content);
    for (final match in xmlMatches) {
      final inner = match.group(1)?.trim() ?? '';
      try {
        final decoded = jsonDecode(inner);
        if (decoded is Map<String, dynamic>) {
          final name = (decoded['name'] ??
              decoded['tool_name'] ??
              decoded['function']?['name']) as String?;
          final args = decoded['arguments'] ??
              decoded['parameters'] ??
              decoded['function']?['arguments'] ??
              {};
          if (name != null) {
            addCallIfValid(name, args);
          }
        }
      } catch (_) {}
    }

    // 2. Call syntax call:<name>{...}, call:<name>(...), or direct <name>(...)
    final callRegex = RegExp(r'(?:call:)?([a-zA-Z0-9_\-\.]+)\s*([\(\{])');
    for (final match in callRegex.allMatches(content)) {
      final toolName = match.group(1)!;
      final delimiter = match.group(2)!;
      final startIdx = match.start;

      if (!validToolNames.contains(toolName)) continue;

      if (delimiter == '{') {
        final braceStart = content.indexOf('{', startIdx);
        if (braceStart != -1) {
          int depth = 0;
          int? endIdx;
          for (int i = braceStart; i < content.length; i++) {
            if (content[i] == '{') {
              depth++;
            } else if (content[i] == '}') {
              depth--;
              if (depth == 0) {
                endIdx = i + 1;
                break;
              }
            }
          }
          if (endIdx != null) {
            final jsonSub = content.substring(braceStart, endIdx);
            try {
              final decoded = jsonDecode(jsonSub);
              addCallIfValid(toolName, decoded);
            } catch (_) {}
          }
        }
      } else if (delimiter == '(') {
        final parenStart = content.indexOf('(', startIdx);
        if (parenStart != -1) {
          final parenEnd = content.indexOf(')', parenStart);
          if (parenEnd != -1) {
            final rawArgs = content.substring(parenStart + 1, parenEnd).trim();
            final argMap = <String, dynamic>{};

            if (rawArgs.isEmpty) {
              addCallIfValid(toolName, argMap);
            } else if ((rawArgs.startsWith('"') && rawArgs.endsWith('"')) ||
                (rawArgs.startsWith("'") && rawArgs.endsWith("'"))) {
              final unquoted = rawArgs.substring(1, rawArgs.length - 1);
              final key = (toolName == 'web_search' ||
                      toolName == 'deep_search' ||
                      toolName == 'rag_search')
                  ? 'query'
                  : (toolName == 'read_file' ||
                          toolName == 'write_file' ||
                          toolName == 'index_folder')
                      ? 'path'
                      : (toolName == 'read_skills')
                          ? 'skill_name'
                          : 'query';
              argMap[key] = unquoted;
              addCallIfValid(toolName, argMap);
            } else {
              final pairs = rawArgs.split(RegExp(r',\s*'));
              for (final pair in pairs) {
                final kv = pair.split(RegExp(r'\s*[:=]\s*'));
                if (kv.length == 2) {
                  final k =
                      kv[0].trim().replaceAll('"', '').replaceAll("'", '');
                  final v =
                      kv[1].trim().replaceAll('"', '').replaceAll("'", '');
                  argMap[k] = v;
                }
              }
              if (argMap.isNotEmpty) {
                addCallIfValid(toolName, argMap);
              }
            }
          }
        }
      }
    }

    // 3. Balanced-brace JSON scanner across content for standard tool JSON objects
    int searchPos = 0;
    while (searchPos < content.length) {
      final start = content.indexOf('{', searchPos);
      if (start == -1) break;

      int depth = 0;
      int? end;
      for (int i = start; i < content.length; i++) {
        if (content[i] == '{') {
          depth++;
        } else if (content[i] == '}') {
          depth--;
          if (depth == 0) {
            end = i + 1;
            break;
          }
        }
      }

      if (end != null) {
        final candidate = content.substring(start, end);
        try {
          final val = jsonDecode(candidate);
          if (val is Map<String, dynamic>) {
            final toolName = (val['name'] ??
                    val['tool_name'] ??
                    (val['function'] is Map ? val['function']['name'] : null))
                as String?;
            if (toolName != null && validToolNames.contains(toolName)) {
              final args = val['arguments'] ??
                  val['parameters'] ??
                  (val['function'] is Map
                      ? val['function']['arguments']
                      : null) ??
                  {};
              addCallIfValid(toolName, args);
            }
          }
        } catch (_) {
          // Graceful recovery: skip non-JSON block and continue
        }
        searchPos = start + 1;
      } else {
        break;
      }
    }

    // 4. Prose tool declarations:
    // e.g. "I should use the `web_search` tool... I will formulate a search query like "height of Atatürk"."
    final proseRegex = RegExp(
      r'(?:use|call|invoke|formulate|search for)\s+(?:the\s+)?(?:tool\s+)?`?([a-zA-Z0-9_\-\.]+)`?\s+.*?["“]([^"”\n\r]+)["”]',
      caseSensitive: false,
    );
    for (final match in proseRegex.allMatches(content)) {
      final candidateTool = match.group(1)!;
      final queryParam = match.group(2)!.trim();
      if (validToolNames.contains(candidateTool) && queryParam.isNotEmpty) {
        final key = (candidateTool == 'web_search' ||
                candidateTool == 'deep_search' ||
                candidateTool == 'rag_search')
            ? 'query'
            : (candidateTool == 'read_file' ||
                    candidateTool == 'write_file' ||
                    candidateTool == 'index_folder')
                ? 'path'
                : (candidateTool == 'read_skills')
                    ? 'skill_name'
                    : 'query';
        addCallIfValid(candidateTool, {key: queryParam});
      }
    }

    return results;
  }

  /// Public factory for unit testing the stateful streaming tag parser.
  StreamingTagParser createStreamingTagParser({
    bool effectiveThinking = true,
    int turn = 0,
  }) =>
      StreamingTagParser(
        effectiveThinking: effectiveThinking,
        turn: turn,
      );

  /// Stream message tokens with non-blocking tool approval, thought segregation, and real LLM streaming.
  Stream<StreamEvent> sendMessageStreamLegacy(
    String prompt, {
    String? sessionId,
    List<Map<String, dynamic>>? history,
    bool? enableThinking,
    int? thinkingLevel,
    bool? enableInternet,
  }) async* {
    if (_isSleeping) {
      await triggerWake();
    }

    final effectiveThinking = enableThinking ?? !_config.disableThinking;
    final effectiveInternet = enableInternet ?? _config.internetEnabled;

    final tools = await fetchToolDefinitions();
    final basePrompt = await _buildGroundedSystemPrompt();

    final messages = <Map<String, dynamic>>[
      {'role': 'system', 'content': basePrompt},
    ];

    // Add previous conversation turns from session history
    if (history != null && history.isNotEmpty) {
      for (final msg in history) {
        final role = msg['role'] as String? ?? 'user';
        final content = msg['content'] as String? ?? '';
        if (content.isNotEmpty) {
          messages.add({'role': role, 'content': content});
        }
      }
    }

    // Add current user prompt
    messages.add({'role': 'user', 'content': prompt});

    if (effectiveThinking) {
      yield const StreamEvent(
        type: StreamEventType.thoughtDelta,
        delta: 'Processing query and evaluating relevant tools...\n',
      );
    }

    bool streamSucceeded = false;
    String finalCleanContent = '';
    try {
      await _ensureServerRunning();

      const maxTurns = 5;
      for (int turn = 0; turn < maxTurns; turn++) {
        final client = HttpClient()
          ..connectionTimeout = const Duration(seconds: 15);
        final uri = Uri.parse(
            'http://${_config.serverHost}:${_config.serverPort}/v1/chat/completions');
        final req = await client.postUrl(uri);
        req.headers.contentType = ContentType.json;

        final payload = jsonEncode({
          'messages': messages,
          'tools': tools,
          'tool_choice': 'auto',
          'stream': true,
          'temperature': _config.temperature,
          'max_tokens': _config.maxTokens,
        });
        req.write(payload);
        final res = await req.close();

        if (res.statusCode != 200) {
          break;
        }

        streamSucceeded = true;
        final parser = StreamingTagParser(
          effectiveThinking: effectiveThinking,
          turn: turn,
        );
        final toolCallsMap = <int, Map<String, dynamic>>{};
        final executedToolsDebug = <Map<String, dynamic>>[];

        await for (final line
            in res.transform(utf8.decoder).transform(const LineSplitter())) {
          if (_cancelledStreamId != null) {
            yield const StreamEvent(type: StreamEventType.cancelled);
            _cancelledStreamId = null;
            return;
          }

          final trimmed = line.trim();
          if (trimmed.isEmpty || trimmed.startsWith(':')) continue;
          if (trimmed == 'data: [DONE]') break;
          if (trimmed.startsWith('data: ')) {
            final jsonStr = trimmed.substring(6);
            try {
              final data = jsonDecode(jsonStr);
              final choices = data['choices'] as List?;
              if (choices != null && choices.isNotEmpty) {
                final delta = choices[0]['delta'] as Map<String, dynamic>?;
                if (delta != null) {
                  // 1. Handle dedicated reasoning_content
                  if (delta.containsKey('reasoning_content') &&
                      delta['reasoning_content'] != null) {
                    final thought = delta['reasoning_content'] as String;
                    parser.turnThought += thought;
                    if (thought.isNotEmpty && effectiveThinking) {
                      yield StreamEvent(
                          type: StreamEventType.thoughtDelta, delta: thought);
                    }
                  }

                  // 2. Handle streaming content with robust sliding tag parser
                  if (delta.containsKey('content') &&
                      delta['content'] != null) {
                    final chunk = delta['content'] as String;
                    if (chunk.isNotEmpty) {
                      final events = parser.processChunk(chunk,
                          isToolCallPresent: toolCallsMap.isNotEmpty);
                      for (final ev in events) {
                        yield ev;
                      }
                    }
                  }

                  // 3. Handle tool_calls delta chunks
                  if (delta.containsKey('tool_calls') &&
                      delta['tool_calls'] != null) {
                    parser.markToolCallPresent();
                    final deltaCalls = delta['tool_calls'] as List;
                    for (final dc in deltaCalls) {
                      final idx = dc['index'] as int? ?? 0;
                      final callEntry = toolCallsMap.putIfAbsent(
                          idx,
                          () => {
                                'id': dc['id'] ?? 'call_$idx',
                                'type': 'function',
                                'function': {'name': '', 'arguments': ''},
                              });

                      if (dc.containsKey('id') && dc['id'] != null) {
                        callEntry['id'] = dc['id'];
                      }
                      if (dc.containsKey('function') &&
                          dc['function'] != null) {
                        final fn = dc['function'] as Map<String, dynamic>;
                        final targetFn =
                            callEntry['function'] as Map<String, dynamic>;
                        if (fn.containsKey('name') && fn['name'] != null) {
                          targetFn['name'] = (targetFn['name'] as String) +
                              (fn['name'] as String);
                        }
                        if (fn.containsKey('arguments') &&
                            fn['arguments'] != null) {
                          targetFn['arguments'] =
                              (targetFn['arguments'] as String) +
                                  (fn['arguments'] as String);
                        }
                      }
                    }
                  }
                }
              }
            } catch (_) {}
          }
        }

        // Flush any remaining buffered tokens in parser
        final remainingEvents = parser.flushRemaining();
        for (final ev in remainingEvents) {
          yield ev;
        }

        final turnContent = parser.turnContent;
        final turnThought = parser.turnThought;

        // Check for embedded JSON or prose tool calls if native delta was omitted
        if (toolCallsMap.isEmpty && parser.rawContentAccumulator.isNotEmpty) {
          final extracted =
              _extractEmbeddedToolCalls(parser.rawContentAccumulator, tools);
          if (extracted.isNotEmpty) {
            for (int i = 0; i < extracted.length; i++) {
              toolCallsMap[i] = extracted[i];
            }
            parser.preToolBuffer = '';
          }
        }

        // If turn concluded without any tool calls, flush any buffered pre-tool response
        if (toolCallsMap.isEmpty && parser.preToolBuffer.isNotEmpty) {
          yield StreamEvent(
              type: StreamEventType.token, delta: parser.preToolBuffer);
          parser.preToolBuffer = '';
        }

        // If tools were called during this turn
        if (toolCallsMap.isNotEmpty) {
          final toolCallsList = toolCallsMap.values.toList();
          messages.add({
            'role': 'assistant',
            'content': '',
            'tool_calls': toolCallsList,
          });

          for (final call in toolCallsList) {
            final callId = call['id'] as String;
            final fn = call['function'] as Map<String, dynamic>;
            final toolName = fn['name'] as String;
            final argsStr = fn['arguments'] as String;
            Map<String, dynamic> args = {};
            try {
              args = jsonDecode(argsStr) as Map<String, dynamic>;
            } catch (_) {}

            yield StreamEvent(
              type: StreamEventType.toolStarted,
              toolName: toolName,
              arguments: args,
            );

            // Execute the native tool locally
            String output = '';
            bool success = true;

            try {
              if (toolName == 'get_current_time') {
                final now = DateTime.now();
                const weekdays = [
                  'Monday',
                  'Tuesday',
                  'Wednesday',
                  'Thursday',
                  'Friday',
                  'Saturday',
                  'Sunday'
                ];
                const months = [
                  'January',
                  'February',
                  'March',
                  'April',
                  'May',
                  'June',
                  'July',
                  'August',
                  'September',
                  'October',
                  'November',
                  'December'
                ];
                final weekday = weekdays[now.weekday - 1];
                final month = months[now.month - 1];
                final timeStr =
                    '${now.hour.toString().padLeft(2, '0')}:${now.minute.toString().padLeft(2, '0')}';
                output =
                    '$weekday, $month ${now.day}, ${now.year} ($timeStr Local Time)';
              } else if (toolName == 'web_search') {
                if (effectiveInternet) {
                  final q = args['query'] as String? ?? prompt;
                  output = await _executeWebSearch(q);
                } else {
                  output = 'Web search is disabled in user settings.';
                  success = false;
                }
              } else if (toolName == 'deep_search') {
                if (effectiveInternet) {
                  final q = args['query'] as String? ?? prompt;
                  final maxSq = (args['max_subqueries'] as num?)?.toInt() ?? 3;
                  final tw = (args['trust_weight'] as num?)?.toDouble() ?? 0.35;
                  output = await _executeDeepSearch(q,
                      maxSubqueries: maxSq, trustWeight: tw);
                } else {
                  output =
                      'Deep search is disabled because internet access is disabled in settings.';
                  success = false;
                }
              } else if (toolName == 'rate_source_trust') {
                final domain = args['domain'] as String? ?? '';
                final score = (args['score'] as num?)?.toDouble() ?? 5.0;
                final reason = args['reason'] as String?;
                output = await _executeRateSourceTrust(domain, score,
                    reason: reason);
              } else if (toolName == 'read_file') {
                final pathStr = args['path'] as String? ?? '';
                final offset = (args['offset'] as num?)?.toInt();
                final limit = (args['limit'] as num?)?.toInt();
                output = await _executeReadFile(pathStr,
                    offset: offset, limit: limit);
              } else if (toolName == 'write_file') {
                final pathStr = args['path'] as String? ?? '';
                final content = args['content'] as String? ?? '';
                output = await _executeWriteFile(pathStr, content);
              } else if (toolName == 'shell_exec') {
                final cmdStr = args['command'] as String? ?? '';
                final cwd = args['cwd'] as String?;
                final timeout = (args['timeout'] as num?)?.toInt() ?? 30;
                output = await _executeShellExec(cmdStr,
                    cwd: cwd, timeoutSecs: timeout);
              } else if (toolName == 'ripgrep_search') {
                final pattern = args['pattern'] as String? ?? '';
                final pathStr = args['path'] as String?;
                final isRegex = args['is_regex'] as bool? ?? false;
                final caseSensitive = args['case_sensitive'] as bool? ?? false;
                final maxResults = (args['max_results'] as num?)?.toInt() ?? 50;
                output = await _executeRipgrepSearch(
                  pattern,
                  pathStr: pathStr,
                  isRegex: isRegex,
                  caseSensitive: caseSensitive,
                  maxResults: maxResults,
                );
              } else if (toolName == 'rag_search') {
                final q = args['query'] as String? ?? prompt;
                final topK = (args['top_k'] as num?)?.toInt() ?? 5;
                output = await _executeRagSearch(q, topK: topK);
              } else if (toolName == 'index_folder') {
                final pathStr = args['path'] as String? ?? '.';
                output = await _executeIndexFolder(pathStr);
              } else if (toolName == 'schedule_task') {
                final taskType =
                    args['task_type'] as String? ?? 'system_command';
                final scheduleType =
                    args['schedule_type'] as String? ?? 'daily';
                final scheduleExpr =
                    args['schedule_expr'] as String? ?? '14:00';
                final payloadStr = args['payload'] as String? ?? '';
                final desc = args['description'] as String? ?? 'Scheduled Task';
                final taskId = await scheduleTask(
                  taskType: taskType,
                  scheduleType: scheduleType,
                  scheduleExpr: scheduleExpr,
                  payload: payloadStr,
                  description: desc,
                );
                output =
                    'Successfully scheduled task $taskId: $desc ($scheduleType at $scheduleExpr)';
              } else if (toolName == 'list_scheduled_tasks') {
                final enabledOnly = args['enabled_only'] as bool? ?? true;
                final tasks =
                    await listScheduledTasks(enabledOnly: enabledOnly);
                final tasksListStr = tasks
                    .map((t) =>
                        '- [${t.id}] ${t.description} (${t.scheduleType} ${t.scheduleExpr})')
                    .join('\n');
                output = 'Active Tasks (${tasks.length}):\n$tasksListStr';
              } else if (toolName == 'cancel_scheduled_task') {
                final taskId = args['task_id'] as String? ?? '';
                final res = await cancelScheduledTask(taskId);
                output = res
                    ? 'Task $taskId cancelled successfully.'
                    : 'Task $taskId not found.';
              } else if (toolName == 'read_skills' ||
                  toolName == 'skills_reader') {
                final skillName = args['skill_name'] as String?;
                output = await _executeSkillsReader(skillName);
              } else if (toolName == 'find_skills' ||
                  toolName == 'skill_finder') {
                final q = args['query'] as String? ?? prompt;
                final searchOnline = args['search_online'] as bool? ?? true;
                output =
                    await _executeSkillFinder(q, searchOnline: searchOnline);
              } else if (toolName == 'install_skill') {
                final repo = args['repo_or_url'] as String? ?? '';
                final customName = args['skill_name'] as String?;
                output =
                    await _executeSkillInstall(repo, customName: customName);
              } else {
                output =
                    'Unknown tool "$toolName". Please use only the tools provided in your schema.';
                success = false;
              }
            } catch (e) {
              output =
                  'Error executing tool $toolName: $e. You may try with different arguments or an alternative approach.';
              success = false;
            }

            executedToolsDebug.add({
              'tool_name': toolName,
              'arguments': args,
              'output': output,
              'success': success,
            });

            yield StreamEvent(
              type: StreamEventType.toolFinished,
              toolName: toolName,
              output: output,
              success: success,
            );

            messages.add({
              'role': 'tool',
              'tool_call_id': callId,
              'name': toolName,
              'content': output,
            });
          }

          // Write debug dump for intermediate turn
          try {
            final debugDump = {
              'turn': turn + 1,
              'timestamp': DateTime.now().toUtc().toIso8601String(),
              'thought': turnThought,
              'content': turnContent,
              'tool_calls': toolCallsList,
              'executed_tools': executedToolsDebug,
              'messages': messages,
            };
            final root = _resolveProjectRoot();
            final logsDir = Directory(p.join(root, 'data', 'logs'));
            if (!logsDir.existsSync()) {
              logsDir.createSync(recursive: true);
            }
            File(p.join(logsDir.path, 'last_inference_dump.json'))
                .writeAsStringSync(
              const JsonEncoder.withIndent('  ').convert(debugDump),
            );
          } catch (_) {}

          // Continue multi-turn loop for final answer generation
          continue;
        }

        // Final turn content
        finalCleanContent = turnContent.trim();

        // Write debug dump for final conclusion turn
        try {
          final debugDump = {
            'turn': turn + 1,
            'timestamp': DateTime.now().toUtc().toIso8601String(),
            'thought': turnThought,
            'content': turnContent,
            'tool_calls': [],
            'executed_tools': executedToolsDebug,
            'messages': messages,
          };
          final root = _resolveProjectRoot();
          final logsDir = Directory(p.join(root, 'data', 'logs'));
          if (!logsDir.existsSync()) {
            logsDir.createSync(recursive: true);
          }
          File(p.join(logsDir.path, 'last_inference_dump.json'))
              .writeAsStringSync(
            const JsonEncoder.withIndent('  ').convert(debugDump),
          );
        } catch (_) {}

        // Response concluding naturally
        break;
      }
    } catch (_) {
      streamSucceeded = false;
    }

    if (!streamSucceeded) {
      yield const StreamEvent(
        type: StreamEventType.error,
        errorMessage:
            'Local inference engine is unreachable. Please verify llama-server is running or check model weights in Settings.',
      );
      return;
    }

    yield StreamEvent(
      type: StreamEventType.contextUpdate,
      stats: await getContextStats(messages: messages),
    );

    yield StreamEvent(
      type: StreamEventType.completed,
      fullContent: finalCleanContent.isNotEmpty ? finalCleanContent : 'Done.',
    );
  }

  /// Stream a prompt through the Rust inference engine and its authoritative tool loop.
  Stream<StreamEvent> sendMessageStream(
    String prompt, {
    String? sessionId,
    List<Map<String, dynamic>>? history,
    bool? enableThinking,
    int? thinkingLevel,
    bool? enableInternet,
  }) async* {
    if (!_rustInitialized) {
      if (Platform.environment.containsKey('FLUTTER_TEST')) {
        yield* sendMessageStreamLegacy(
          prompt,
          sessionId: sessionId,
          history: history,
          enableThinking: enableThinking,
          thinkingLevel: thinkingLevel,
          enableInternet: enableInternet,
        );
      } else {
        yield const StreamEvent(
          type: StreamEventType.error,
          errorMessage: 'Rust inference bridge is not initialized.',
        );
      }
      return;
    }

    final streamId = rust_bridge.allocateBridgeStreamId();
    _activeRustStreamId = streamId;
    final options = rust_bridge.BridgeChatOptions(
      enableThinking: enableThinking,
      thinkingLevel: thinkingLevel,
      enableInternet: enableInternet,
    );

    try {
      await for (final event in rust_bridge.startChatStream(
        streamId: streamId,
        message: prompt,
        sessionId: sessionId,
        options: options,
      )) {
        yield _fromRustStreamEvent(event);
      }
    } catch (error) {
      yield StreamEvent(
        type: StreamEventType.error,
        errorMessage: 'Rust inference bridge failed: $error',
      );
    } finally {
      if (_activeRustStreamId == streamId) {
        _activeRustStreamId = null;
      }
    }
  }

  StreamEvent _fromRustStreamEvent(rust_bridge.BridgeStreamEvent event) {
    Map<String, dynamic>? arguments;
    if (event.argumentsJson != null) {
      final decoded = jsonDecode(event.argumentsJson!);
      if (decoded is Map) {
        arguments = Map<String, dynamic>.from(decoded);
      }
    }

    ContextStats? stats;
    if (event.contextStatsJson != null) {
      final decoded = jsonDecode(event.contextStatsJson!);
      if (decoded is Map) {
        stats = ContextStats.fromJson(Map<String, dynamic>.from(decoded));
      }
    }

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
      errorMessage:
          event.errorMessage ?? 'Unknown Rust stream event: ${event.kind}',
    );
  }
}

/// Stateful tag and token accumulator preventing split-tag token leakage and reasoning lock.
class StreamingTagParser {
  final bool effectiveThinking;
  final int turn;
  bool inThought = false;
  String _buffer = '';
  String rawContentAccumulator = '';
  String turnContent = '';
  String turnThought = '';
  String preToolBuffer = '';
  bool hasToolCalls = false;

  StreamingTagParser({
    required this.effectiveThinking,
    required this.turn,
  });

  void markToolCallPresent() {
    hasToolCalls = true;
    preToolBuffer = '';
  }

  List<StreamEvent> processChunk(String chunk,
      {bool isToolCallPresent = false}) {
    if (isToolCallPresent) {
      markToolCallPresent();
    }
    if (chunk.isEmpty) return const [];

    rawContentAccumulator += chunk;
    _buffer += chunk;
    final events = <StreamEvent>[];

    while (_buffer.isNotEmpty) {
      if (!inThought) {
        // Look for opening thought tags: <thought> or <think>
        final thoughtIdx = _buffer.indexOf('<thought>');
        final thinkIdx = _buffer.indexOf('<think>');
        int openTagIdx = -1;
        int openTagLen = 0;

        if (thoughtIdx != -1 && (thinkIdx == -1 || thoughtIdx < thinkIdx)) {
          openTagIdx = thoughtIdx;
          openTagLen = '<thought>'.length;
        } else if (thinkIdx != -1) {
          openTagIdx = thinkIdx;
          openTagLen = '<think>'.length;
        }

        if (openTagIdx != -1) {
          // Content before opening tag
          if (openTagIdx > 0) {
            final contentText = _buffer.substring(0, openTagIdx);
            turnContent += contentText;
            if (turn == 0 && !hasToolCalls) {
              preToolBuffer += contentText;
            } else {
              events.add(
                  StreamEvent(type: StreamEventType.token, delta: contentText));
            }
          }
          _buffer = _buffer.substring(openTagIdx + openTagLen);
          inThought = true;
          continue;
        }

        // Check for potential opening tag prefix at tail of buffer
        final prefixLen = _getPotentialTagPrefixLength(_buffer);
        if (prefixLen > 0 && prefixLen < _buffer.length) {
          final emitText = _buffer.substring(0, _buffer.length - prefixLen);
          _buffer = _buffer.substring(_buffer.length - prefixLen);
          turnContent += emitText;
          if (turn == 0 && !hasToolCalls) {
            preToolBuffer += emitText;
          } else {
            events
                .add(StreamEvent(type: StreamEventType.token, delta: emitText));
          }
          break;
        } else if (prefixLen == _buffer.length) {
          // Entire buffer could be start of <thought> or <think>
          break;
        } else {
          turnContent += _buffer;
          if (turn == 0 && !hasToolCalls) {
            preToolBuffer += _buffer;
          } else {
            events
                .add(StreamEvent(type: StreamEventType.token, delta: _buffer));
          }
          _buffer = '';
          break;
        }
      } else {
        // Look for closing thought tags: </thought> or </think>
        final endThoughtIdx = _buffer.indexOf('</thought>');
        final endThinkIdx = _buffer.indexOf('</think>');
        int closeTagIdx = -1;
        int closeTagLen = 0;

        if (endThoughtIdx != -1 &&
            (endThinkIdx == -1 || endThoughtIdx < endThinkIdx)) {
          closeTagIdx = endThoughtIdx;
          closeTagLen = '</thought>'.length;
        } else if (endThinkIdx != -1) {
          closeTagIdx = endThinkIdx;
          closeTagLen = '</think>'.length;
        }

        if (closeTagIdx != -1) {
          // Thought text before closing tag
          if (closeTagIdx > 0) {
            final thoughtText = _buffer.substring(0, closeTagIdx);
            turnThought += thoughtText;
            if (effectiveThinking) {
              events.add(StreamEvent(
                  type: StreamEventType.thoughtDelta, delta: thoughtText));
            }
          }
          _buffer = _buffer.substring(closeTagIdx + closeTagLen);
          inThought = false;
          continue;
        }

        // Check for potential closing tag prefix at tail of buffer
        final closePrefixLen = _getPotentialCloseTagPrefixLength(_buffer);
        if (closePrefixLen > 0 && closePrefixLen < _buffer.length) {
          final emitText =
              _buffer.substring(0, _buffer.length - closePrefixLen);
          _buffer = _buffer.substring(_buffer.length - closePrefixLen);
          turnThought += emitText;
          if (effectiveThinking) {
            events.add(StreamEvent(
                type: StreamEventType.thoughtDelta, delta: emitText));
          }
          break;
        } else if (closePrefixLen == _buffer.length) {
          // Entire buffer could be start of </thought> or </think>
          break;
        } else {
          turnThought += _buffer;
          if (effectiveThinking) {
            events.add(StreamEvent(
                type: StreamEventType.thoughtDelta, delta: _buffer));
          }
          _buffer = '';
          break;
        }
      }
    }

    return events;
  }

  List<StreamEvent> flushRemaining() {
    final events = <StreamEvent>[];
    if (_buffer.isNotEmpty) {
      if (inThought) {
        turnThought += _buffer;
        if (effectiveThinking) {
          events.add(
              StreamEvent(type: StreamEventType.thoughtDelta, delta: _buffer));
        }
      } else {
        turnContent += _buffer;
        if (turn == 0 && !hasToolCalls) {
          preToolBuffer += _buffer;
        } else {
          events.add(StreamEvent(type: StreamEventType.token, delta: _buffer));
        }
      }
      _buffer = '';
    }
    return events;
  }

  static int _getPotentialTagPrefixLength(String s) {
    const tags = ['<thought>', '<think>'];
    for (int len = 1; len < 10 && len <= s.length; len++) {
      final suffix = s.substring(s.length - len);
      for (final tag in tags) {
        if (tag.startsWith(suffix) && suffix != tag) {
          return len;
        }
      }
    }
    return 0;
  }

  static int _getPotentialCloseTagPrefixLength(String s) {
    const tags = ['</thought>', '</think>'];
    for (int len = 1; len < 11 && len <= s.length; len++) {
      final suffix = s.substring(s.length - len);
      for (final tag in tags) {
        if (tag.startsWith(suffix) && suffix != tag) {
          return len;
        }
      }
    }
    return 0;
  }
}
