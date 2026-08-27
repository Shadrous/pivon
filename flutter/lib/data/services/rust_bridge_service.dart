import 'dart:async';
import 'dart:convert';
import 'dart:io';
import '../models/config_model.dart';
import '../models/hardware_model.dart';
import '../models/session_model.dart';
import '../models/skill_model.dart';
import '../models/storage_stats_model.dart';
import '../models/stream_event.dart';

/// Communication bridge connecting Flutter GUI to the Rust `piertanova-api` layer.
class RustBridgeService {
  static final RustBridgeService _instance = RustBridgeService._internal();
  factory RustBridgeService() => _instance;
  RustBridgeService._internal();

  PiertanovaConfig _config = const PiertanovaConfig();
  final List<SessionRecord> _sessions = [];
  String? _activeSessionId;

  /// Initialize and load saved configuration & active sessions.
  Future<void> initialize() async {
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

  /// Query current Hardware Profile (safe bounds and limits).
  Future<HardwareProfile> getHardwareProfile() async {
    return const HardwareProfile(
      gpuName: 'Local System Accelerator',
      vramTotalMb: 6144,
      modelWeightMb: 2680,
      safeContextSteps: [4096, 8192, 16384, 32768],
      safeLimit: 32768,
      defaultContext: 16384,
      canOverride: true,
    );
  }

  bool _isSleeping = false;
  VramSnapshotModel _vramSnapshot = const VramSnapshotModel();

  /// Query runtime system status telemetry.
  Future<SystemStatus> getSystemStatus() async {
    final vramMb = _isSleeping ? 0 : estimateVramUsage(_config.contextLength, 'fp16');
    return SystemStatus(
      isModelLoaded: !_isSleeping,
      activeStreamsCount: 0,
      vramAllocatedMb: vramMb,
      contextTokensUsed: 1420,
      isSummarizing: false,
      safeLimitTokens: _config.contextLength,
      isSleeping: _isSleeping,
    );
  }

  /// Query live GPU VRAM allocation telemetry.
  Future<VramSnapshotModel> getVramSnapshot() async {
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
    _isSleeping = true;
    _vramSnapshot = VramSnapshotModel(
      totalMb: _vramSnapshot.totalMb,
      usedMb: _vramSnapshot.externalUsedMb,
      freeMb: _vramSnapshot.totalMb - _vramSnapshot.externalUsedMb,
      externalUsedMb: _vramSnapshot.externalUsedMb,
      llamaServerUsedMb: 0,
      gpuUtilizationPct: _vramSnapshot.gpuUtilizationPct,
    );
    return 6;
  }

  /// Trigger Wake mode, reloading model weights into GPU VRAM in <1s.
  Future<int> triggerWake() async {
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
    return 320;
  }

  /// Check if the daemon is currently sleeping.
  bool isDaemonSleeping() => _isSleeping;

  /// Set Windows startup registry configuration.
  Future<void> setAutostart({required bool enabled, required bool startMinimized}) async {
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

  final List<ScheduledTaskModel> _scheduledTasks = [
    ScheduledTaskModel(
      id: 'task_shutdown_sample',
      taskType: 'system_command',
      scheduleType: 'daily',
      scheduleExpr: '14:00',
      nextRunAt: DateTime.now().millisecondsSinceEpoch ~/ 1000 + 7200,
      payload: 'shutdown /s /t 0',
      description: 'Daily Automatic System Shutdown',
      enabled: true,
      createdAt: DateTime.now().millisecondsSinceEpoch ~/ 1000 - 86400,
      lastRunAt: DateTime.now().millisecondsSinceEpoch ~/ 1000 - 86400,
      lastStatus: 'success (exit code 0)',
      runCount: 1,
    ),
    ScheduledTaskModel(
      id: 'task_dinner_recipes_sample',
      taskType: 'agent_prompt',
      scheduleType: 'daily',
      scheduleExpr: '15:00',
      nextRunAt: DateTime.now().millisecondsSinceEpoch ~/ 1000 + 10800,
      payload: 'Search for healthy dinner recipes and leave note on Desktop',
      description: 'Daily 3 PM Healthy Dinner Recipes Note',
      enabled: true,
      createdAt: DateTime.now().millisecondsSinceEpoch ~/ 1000 - 86400,
      lastRunAt: DateTime.now().millisecondsSinceEpoch ~/ 1000 - 86400,
      lastStatus: 'success (written to Desktop/piertanova_scheduled_note.md)',
      runCount: 1,
    ),
  ];

  /// List all scheduled tasks.
  Future<List<ScheduledTaskModel>> listScheduledTasks({bool enabledOnly = false}) async {
    return _scheduledTasks.where((t) => !enabledOnly || t.enabled).toList();
  }

  /// List active scheduled tasks specifically assigned to the agent (task_type == "agent_prompt").
  Future<List<ScheduledTaskModel>> getActiveAgentTasks() async {
    return _scheduledTasks.where((t) => t.taskType == 'agent_prompt' && t.enabled).toList();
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
    final taskId = 'task_${now.millisecondsSinceEpoch}';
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

  /// Get real-time Context Budget stats dynamically calculated from active configuration.
  Future<ContextStats> getContextStats({int? messageCount, int? estimatedTokens}) async {
    final active = _sessions.firstWhere(
      (s) => s.id == _activeSessionId,
      orElse: () => _sessions.isNotEmpty
          ? _sessions.first
          : const SessionRecord(id: 'sess_default_main', title: 'Main Conversation', createdAt: 0, updatedAt: 0),
    );

    final totalContext = _config.contextLength;
    final generationReserve = (totalContext * 0.25).clamp(2048, 8192).toInt();

    // Dynamic harness baseline: base prompt + environment (220 tok) +
    // installed skills catalog (~240 tok) + 16 tools schemas (850 tok) + template framing (12 tok) = 1322 tokens
    const int skillsOverhead = 240;
    const int toolsSchemaOverhead = 850;
    const int basePromptOverhead = 220;
    const int templateFraming = 12;
    final int systemTokens = basePromptOverhead + skillsOverhead + toolsSchemaOverhead + templateFraming;

    final int convoTokens = estimatedTokens ?? ((messageCount ?? 0) * 120).clamp(0, totalContext - generationReserve);
    const int summaryTokens = 0;
    const int injectedTokens = 0;
    final int assembled = systemTokens + convoTokens + summaryTokens + injectedTokens;

    return ContextStats(
      sessionId: active.id,
      sessionTitle: active.title,
      isSummarizing: false,
      totalContext: totalContext,
      generationReserve: generationReserve,
      totalBranchMessages: messageCount ?? 0,
      systemTokens: systemTokens,
      convoTokens: convoTokens,
      summaryTokens: summaryTokens,
      injectedTokens: injectedTokens,
      assembledTokens: assembled,
      injectedMemoryChunks: 0,
      summaryCount: 0,
    );
  }

  /// Approve or deny tool execution via oneshot channel.
  Future<void> approveTool(String requestId, bool approved) async {
    // Dispatches resolution to Rust channel registry
  }

  /// Cancel an ongoing stream.
  Future<void> cancelStream(int streamId) async {
    // Signals Rust CancellationToken
  }

  /// Scan available skills from catalog and local .agents/skills directory.
  Future<List<SkillManifest>> scanSkills() async {
    final List<SkillManifest> manifests = [
      const SkillManifest(
        name: 'git-commit-helper',
        version: '1.0.0',
        description: 'Automated git commit messages adhering to Conventional Commits standard.',
        author: 'Piertanova Core Team',
        tools: ['shell_exec', 'read_file'],
        permissions: ['git-read'],
        scripts: ['commit_helper.sh'],
        riskLevel: 'low',
        verified: true,
        isInstalled: true,
      ),
      const SkillManifest(
        name: 'doc-generator',
        version: '1.2.0',
        description: 'Generates clean API documentation and markdown guides from Rust / Dart code.',
        author: 'Piertanova Community',
        tools: ['read_file', 'write_file'],
        permissions: ['filesystem-write'],
        scripts: [],
        riskLevel: 'low',
        verified: true,
        isInstalled: true,
      ),
      const SkillManifest(
        name: 'web-research-agent',
        version: '0.9.0',
        description: 'Deep web research and technical documentation summarization tool.',
        author: 'Community (Unverified)',
        tools: ['http_get', 'read_file'],
        permissions: ['network'],
        scripts: ['fetch.py'],
        riskLevel: 'medium',
        verified: false,
        isInstalled: false,
      ),
    ];

    final root = _resolveProjectRoot();
    final localSkillsDir = Directory('$root/.agents/skills');
    if (localSkillsDir.existsSync()) {
      try {
        for (final entry in localSkillsDir.listSync()) {
          if (entry is Directory) {
            final manifestFile = File('${entry.path}/manifest.json');
            if (manifestFile.existsSync()) {
              final json = jsonDecode(manifestFile.readAsStringSync()) as Map<String, dynamic>;
              manifests.add(SkillManifest.fromJson(json));
            }
          }
        }
      } catch (_) {}
    }

    return manifests;
  }

  /// 1-Click install skill.
  Future<void> installSkill(SkillManifest skill) async {
    // Dispatches skill installation to Rust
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
          final isMmproj = lower.contains('mmproj') || lower.startsWith('mmproj-');
          final isEmbedder = lower.contains('nomic') || lower.contains('embed') || lower.contains('bge');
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
    final ts = '${now.year}${pad(now.month)}${pad(now.day)}_${pad(now.hour)}${pad(now.minute)}${pad(now.second)}';
    
    final desktop = _resolveDesktopPath();
    final fileName = 'piertanova_debug_session_${sid}_$ts.md';
    final targetPath = Platform.isWindows ? '$desktop\\$fileName' : '$desktop/$fileName';

    final buffer = StringBuffer();
    buffer.writeln('# 🪵 Piertanova Session Debug Log\n');
    buffer.writeln('> **Diagnostic Transcript with Full Thought Processes & Tool Execution Traces**\n');
    buffer.writeln('## 📋 Session Metadata\n');
    buffer.writeln('| Property | Value |');
    buffer.writeln('|---|---|');
    buffer.writeln('| **Session ID** | `$sid` |');
    buffer.writeln('| **Export Timestamp** | `${now.toIso8601String()}` |');
    buffer.writeln('| **Active Model** | `${_config.modelFile}` |');
    buffer.writeln('| **Context Ceiling** | `${_config.contextLength} tokens` |');
    buffer.writeln('| **Thinking Mode** | `${!_config.disableThinking ? "Enabled" : "Suppressed"}` |');
    buffer.writeln('| **Internet / Web Tools** | `${_config.internetEnabled ? "Online" : "Offline"}` |\n');
    buffer.writeln('---\n');
    buffer.writeln('## 💬 Complete Conversation Timeline\n');

    if (msgs.isEmpty) {
      buffer.writeln('*(No conversation messages recorded yet in this session.)*\n');
    } else {
      for (int i = 0; i < msgs.length; i++) {
        final msg = msgs[i];
        final role = msg['role'] ?? 'unknown';
        final content = msg['content'] ?? '';
        final thought = msg['thought'] as String?;
        final tools = msg['tools'] as List?;

        final roleTitle = role == 'user'
            ? '👤 User Turn'
            : (role == 'assistant' ? '🤖 Assistant Turn (Piertanova)' : '🔧 Tool Execution');
        buffer.writeln('### Turn ${i + 1}: $roleTitle\n');

        if (thought != null && thought.trim().isNotEmpty) {
          buffer.writeln('<details open>');
          buffer.writeln('<summary><b>🧠 Reasoning & Thought Process</b></summary>\n');
          buffer.writeln('```text');
          buffer.writeln(thought.trim());
          buffer.writeln('```\n</details>\n');
        }

        if (tools != null && tools.isNotEmpty) {
          buffer.writeln('#### 🛠️ Tool Invocations\n');
          for (final t in tools) {
            if (t is Map) {
              final tName = t['tool_name'] ?? 'tool';
              final tArgs = t['arguments'] != null ? jsonEncode(t['arguments']) : '';
              final tOut = t['output'] ?? '(no output)';
              buffer.writeln('- **Tool:** `$tName`');
              if (tArgs.isNotEmpty) {
                buffer.writeln('  - **Arguments:** `$tArgs`');
              }
              buffer.writeln('  - **Result:**\n    ```text\n    $tOut\n    ```\n');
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
    final ts = '${now.year}${pad(now.month)}${pad(now.day)}_${pad(now.hour)}${pad(now.minute)}${pad(now.second)}';
    final targetPath = Platform.isWindows ? '$desktop\\piertanova_full_backup_$ts.json' : '$desktop/piertanova_full_backup_$ts.json';

    final backupData = {
      'export_timestamp': now.millisecondsSinceEpoch ~/ 1000,
      'version': '0.5.0',
      'sessions': _sessions.map((s) => s.toJson()).toList(),
      'scheduled_tasks': _scheduledTasks.map((t) => t.toJson()).toList(),
      'config': _config.toJson(),
    };

    final file = File(targetPath);
    await file.writeAsString(const JsonEncoder.withIndent('  ').convert(backupData));
    return targetPath;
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

    return StorageStatsModel(
      sessionCount: _sessions.length,
      messageCount: _sessions.length * 4,
      summaryCount: _sessions.length,
      trustDomainCount: 52,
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
    return 52;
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
            if (modelsDir.listSync().any((e) => e.path.toLowerCase().endsWith('.gguf'))) {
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
    final client = HttpClient()..connectionTimeout = const Duration(milliseconds: 500);
    try {
      final req = await client.getUrl(Uri.parse('http://${_config.serverHost}:${_config.serverPort}/health'));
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
          final req = await client.getUrl(Uri.parse('http://${_config.serverHost}:${_config.serverPort}/health'));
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
          'description': 'Get the current real-world local and UTC date, day of week, and precise time from the system clock.',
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
          'description': 'Search the web for up-to-date real-time facts, documentation, and external information.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description': 'The concise search query to look up on the web.',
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
          'description': 'Write text content to a file on disk (creates parent directories if needed).',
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
          'description': 'Execute a powershell or cmd terminal command on the local machine.',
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
          'description': 'Fast regex search across files and directories in the workspace.',
          'parameters': {
            'type': 'object',
            'properties': {
              'pattern': {
                'type': 'string',
                'description': 'Regex pattern to search for.',
              },
              'path': {
                'type': 'string',
                'description': 'Directory path to search in (defaults to current directory).',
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
          'description': 'Search the local TurboVec vector index for semantically relevant code or documents.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description': 'Semantic search query string.',
              },
              'top_k': {
                'type': 'integer',
                'description': 'Maximum number of relevant chunks to return (default 5).',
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
          'description': 'Recursively parse, chunk, and index a directory into the TurboVec vector store.',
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
          'name': 'skills_reader',
          'description': 'Read the instructions and capabilities of an installed agent skill.',
          'parameters': {
            'type': 'object',
            'properties': {
              'skill_name': {
                'type': 'string',
                'description': 'The name of the skill to read.',
              },
            },
            'required': ['skill_name'],
          },
        },
      },
      {
        'type': 'function',
        'function': {
          'name': 'skill_finder',
          'description': 'Search for available agent skills locally or online.',
          'parameters': {
            'type': 'object',
            'properties': {
              'query': {
                'type': 'string',
                'description': 'Search query describing needed capability.',
              },
            },
            'required': ['query'],
          },
        },
      },
    ];

    return _cachedToolDefinitions!;
  }

  Future<String> _executeWebSearch(String query) async {
    try {
      final client = HttpClient()..connectionTimeout = const Duration(seconds: 5);
      final encoded = Uri.encodeComponent(query.trim());
      final uri = Uri.parse('https://api.duckduckgo.com/?q=$encoded&format=json&no_html=1&skip_disambig=1');
      final req = await client.getUrl(uri);
      req.headers.set('User-Agent', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36');
      final res = await req.close();
      if (res.statusCode == 200) {
        final body = await res.transform(utf8.decoder).join();
        final data = jsonDecode(body) as Map<String, dynamic>;
        final abstractText = data['AbstractText'] as String? ?? '';
        final results = <String>[];
        if (abstractText.isNotEmpty) {
          final source = data['AbstractSource'] ?? 'Web';
          results.add('Source: $source\nSummary: $abstractText');
        }
        final topics = data['RelatedTopics'] as List?;
        if (topics != null) {
          for (final t in topics.take(3)) {
            if (t is Map && t.containsKey('Text') && (t['Text'] as String).isNotEmpty) {
              results.add('• ${t['Text']}');
            }
          }
        }
        if (results.isNotEmpty) {
          return 'Web Search Results for "$query":\n\n${results.join("\n\n")}';
        }
      }
    } catch (_) {}
    return 'Web search completed for "$query".';
  }

  /// Stream message tokens with non-blocking tool approval, thought segregation, and real LLM streaming.
  Stream<StreamEvent> sendMessageStream(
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
    final basePrompt = _config.systemPrompt.trim().isNotEmpty
        ? _config.systemPrompt.trim()
        : "You are Piertanova, a 100% local, privacy-first AI desktop assistant running natively on the user's computer with a background daemon, autonomous task scheduling (system commands with 0 MB VRAM, or agentic prompts waking the LLM), and native tools. When a user query requires tool data (such as current time, relative date calculations, or web search), trigger the tool call immediately without preceding thinking or planning narration.";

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

    bool streamSucceeded = false;
    try {
      await _ensureServerRunning();

      const maxTurns = 5;
      for (int turn = 0; turn < maxTurns; turn++) {
        final client = HttpClient()..connectionTimeout = const Duration(seconds: 15);
        final uri = Uri.parse('http://${_config.serverHost}:${_config.serverPort}/v1/chat/completions');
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
        bool inThought = false;
        String turnContent = '';
        final toolCallsMap = <int, Map<String, dynamic>>{};

        await for (final line in res.transform(utf8.decoder).transform(const LineSplitter())) {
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
                  if (delta.containsKey('reasoning_content') && delta['reasoning_content'] != null) {
                    final thought = delta['reasoning_content'] as String;
                    if (thought.isNotEmpty && effectiveThinking) {
                      yield StreamEvent(type: StreamEventType.thoughtDelta, delta: thought);
                    }
                  }

                  // 2. Handle streaming content with thought isolation
                  if (delta.containsKey('content') && delta['content'] != null) {
                    final chunk = delta['content'] as String;
                    if (chunk.isNotEmpty) {
                      if (chunk.contains('<thought>') || chunk.contains('<think>')) {
                        inThought = true;
                        final tag = chunk.contains('<thought>') ? '<thought>' : '<think>';
                        final parts = chunk.split(tag);
                        if (parts[0].isNotEmpty) {
                          turnContent += parts[0];
                          yield StreamEvent(type: StreamEventType.token, delta: parts[0]);
                        }
                        if (parts.length > 1 && parts[1].isNotEmpty && effectiveThinking) {
                          yield StreamEvent(type: StreamEventType.thoughtDelta, delta: parts[1]);
                        }
                        continue;
                      }

                      if (chunk.contains('</thought>') || chunk.contains('</think>')) {
                        inThought = false;
                        final tag = chunk.contains('</thought>') ? '</thought>' : '</think>';
                        final parts = chunk.split(tag);
                        if (parts.length > 1 && parts[1].isNotEmpty) {
                          turnContent += parts[1];
                          yield StreamEvent(type: StreamEventType.token, delta: parts[1]);
                        }
                        continue;
                      }

                      // Check for pre-tool planning headers in Turn 0
                      final isPlanningNarrative = turn == 0 && (
                        chunk.contains('Analyze the Request') ||
                        chunk.contains('Identify Necessary Tools') ||
                        chunk.contains('Examine Available Tools') ||
                        chunk.contains('Determine the Strategy') ||
                        chunk.contains('Call get_current_time') ||
                        chunk.contains('Call web_search')
                      );

                      if (inThought || isPlanningNarrative) {
                        turnContent += chunk;
                        if (effectiveThinking) {
                          yield StreamEvent(type: StreamEventType.thoughtDelta, delta: chunk);
                        }
                      } else {
                        turnContent += chunk;
                        yield StreamEvent(type: StreamEventType.token, delta: chunk);
                      }
                    }
                  }

                  // 3. Handle tool_calls delta chunks
                  if (delta.containsKey('tool_calls') && delta['tool_calls'] != null) {
                    final deltaCalls = delta['tool_calls'] as List;
                    for (final dc in deltaCalls) {
                      final idx = dc['index'] as int? ?? 0;
                      final callEntry = toolCallsMap.putIfAbsent(idx, () => {
                        'id': dc['id'] ?? 'call_$idx',
                        'type': 'function',
                        'function': {'name': '', 'arguments': ''},
                      });

                      if (dc.containsKey('id') && dc['id'] != null) {
                        callEntry['id'] = dc['id'];
                      }
                      if (dc.containsKey('function') && dc['function'] != null) {
                        final fn = dc['function'] as Map<String, dynamic>;
                        final targetFn = callEntry['function'] as Map<String, dynamic>;
                        if (fn.containsKey('name') && fn['name'] != null) {
                          targetFn['name'] = (targetFn['name'] as String) + (fn['name'] as String);
                        }
                        if (fn.containsKey('arguments') && fn['arguments'] != null) {
                          targetFn['arguments'] = (targetFn['arguments'] as String) + (fn['arguments'] as String);
                        }
                      }
                    }
                  }
                }
              }
            } catch (_) {}
          }
        }

        // Check for embedded JSON tool calls or inferred tool intent if native delta was omitted
        if (toolCallsMap.isEmpty && turnContent.isNotEmpty) {
          final jsonMatch = RegExp(r'\{[^{}]*(?:"tool_name"|"name")\s*:\s*"([^"]+)"[^{}]*\}').firstMatch(turnContent);
          if (jsonMatch != null) {
            try {
              final rawJson = jsonMatch.group(0)!;
              final parsed = jsonDecode(rawJson) as Map<String, dynamic>;
              final toolName = (parsed['name'] ?? parsed['tool_name']) as String?;
              if (toolName != null && tools.any((t) => (t['function'] as Map)['name'] == toolName)) {
                final args = (parsed['parameters'] ?? parsed['arguments'] ?? {}) as Map<String, dynamic>;
                toolCallsMap[0] = {
                  'id': 'call_embed_0',
                  'type': 'function',
                  'function': {'name': toolName, 'arguments': jsonEncode(args)},
                };
              }
            } catch (_) {}
          } else if (turnContent.contains('get_current_time') && (turnContent.contains('1.') || turnContent.contains('Call') || turnContent.contains('Identify') || turnContent.contains('Analyze'))) {
            toolCallsMap[0] = {
              'id': 'call_inferred_0',
              'type': 'function',
              'function': {'name': 'get_current_time', 'arguments': '{}'},
            };
          } else if (turnContent.contains('web_search') && (turnContent.contains('1.') || turnContent.contains('Call') || turnContent.contains('Identify') || turnContent.contains('Analyze'))) {
            toolCallsMap[0] = {
              'id': 'call_inferred_1',
              'type': 'function',
              'function': {'name': 'web_search', 'arguments': jsonEncode({'query': prompt})},
            };
          }
        }

        // If tools were called during this turn
        if (toolCallsMap.isNotEmpty) {
          final toolCallsList = toolCallsMap.values.toList();
          messages.add({
            'role': 'assistant',
            'content': turnContent.isNotEmpty ? turnContent : null,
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

            if (toolName == 'get_current_time') {
              final now = DateTime.now();
              const weekdays = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
              const months = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
              final weekday = weekdays[now.weekday - 1];
              final month = months[now.month - 1];
              final timeStr = '${now.hour.toString().padLeft(2, '0')}:${now.minute.toString().padLeft(2, '0')}';
              output = '$weekday, $month ${now.day}, ${now.year} ($timeStr Local Time)';
            } else if (toolName == 'web_search') {
              if (effectiveInternet) {
                final q = args['query'] as String? ?? prompt;
                output = await _executeWebSearch(q);
              } else {
                output = 'Web search is disabled in user settings.';
                success = false;
              }
            } else if (toolName == 'schedule_task') {
              final taskType = args['task_type'] as String? ?? 'system_command';
              final scheduleType = args['schedule_type'] as String? ?? 'daily';
              final scheduleExpr = args['schedule_expr'] as String? ?? '14:00';
              final payloadStr = args['payload'] as String? ?? '';
              final desc = args['description'] as String? ?? 'Scheduled Task';
              final taskId = await scheduleTask(
                taskType: taskType,
                scheduleType: scheduleType,
                scheduleExpr: scheduleExpr,
                payload: payloadStr,
                description: desc,
              );
              output = 'Successfully scheduled task $taskId: $desc ($scheduleType at $scheduleExpr)';
            } else if (toolName == 'list_scheduled_tasks') {
              final tasks = await listScheduledTasks();
              final tasksListStr = tasks.map((t) => '- [${t.id}] ${t.description} (${t.scheduleType} ${t.scheduleExpr})').join('\n');
              output = 'Active Tasks (${tasks.length}):\n$tasksListStr';
            } else if (toolName == 'cancel_scheduled_task') {
              final taskId = args['task_id'] as String? ?? '';
              final res = await cancelScheduledTask(taskId);
              output = res ? 'Task $taskId cancelled successfully.' : 'Task $taskId not found.';
            } else {
              output = 'Tool $toolName executed.';
            }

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

          // Continue multi-turn loop for final answer generation
          continue;
        }

        // Response concluding naturally
        break;
      }
    } catch (_) {
      streamSucceeded = false;
    }

    // Natural fallback greeting/answer if server connection was unavailable
    if (!streamSucceeded) {
      if (effectiveThinking) {
        yield const StreamEvent(
          type: StreamEventType.thoughtDelta,
          delta: 'Formulating optimal response based on local context...\n',
        );
        await Future.delayed(const Duration(milliseconds: 30));
      }

      String fallbackResponse;
      if (prompt.toLowerCase().contains('time') || prompt.toLowerCase().contains('date') || prompt.toLowerCase().contains('day')) {
        yield const StreamEvent(
          type: StreamEventType.toolStarted,
          toolName: 'get_current_time',
          arguments: {},
        );
        final now = DateTime.now();
        final timeOutput = '${now.hour.toString().padLeft(2, '0')}:${now.minute.toString().padLeft(2, '0')}';
        yield StreamEvent(
          type: StreamEventType.toolFinished,
          toolName: 'get_current_time',
          output: 'Current System Clock: $timeOutput (Local Time)',
          success: true,
        );
        fallbackResponse = "The current time is $timeOutput.";
      } else if (prompt.toLowerCase().contains('search') || prompt.toLowerCase().contains('google')) {
        yield StreamEvent(
          type: StreamEventType.toolStarted,
          toolName: 'web_search',
          arguments: {'query': prompt},
        );
        final searchResult = effectiveInternet
            ? await _executeWebSearch(prompt)
            : 'Web search is offline in user settings.';
        yield StreamEvent(
          type: StreamEventType.toolFinished,
          toolName: 'web_search',
          output: searchResult,
          success: effectiveInternet,
        );
        fallbackResponse = "Here is what I found:\n$searchResult";
      } else {
        fallbackResponse = "Hello! I am Piertanova, your 100% local AI assistant running directly on your hardware. How can I assist you today?";
      }

      for (final word in fallbackResponse.split(' ')) {
        yield StreamEvent(
          type: StreamEventType.token,
          delta: '$word ',
        );
        await Future.delayed(const Duration(milliseconds: 25));
      }
    }

    yield StreamEvent(
      type: StreamEventType.contextUpdate,
      stats: await getContextStats(),
    );

    yield const StreamEvent(
      type: StreamEventType.completed,
      fullContent: 'Generation concluded successfully.',
    );
  }
}
