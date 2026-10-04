/// Real-time GPU VRAM and Utilization snapshot for Flutter GUI.
class VramSnapshotModel {
  final bool available;
  final String? errorMessage;
  final int? totalMb;
  final int? usedMb;
  final int? freeMb;
  final int? externalUsedMb;
  final int? llamaServerUsedMb;
  final int? gpuUtilizationPct;
  final int? sampledAtUnixMs;

  const VramSnapshotModel({
    this.available = false,
    this.errorMessage,
    this.totalMb,
    this.usedMb,
    this.freeMb,
    this.externalUsedMb,
    this.llamaServerUsedMb,
    this.gpuUtilizationPct,
    this.sampledAtUnixMs,
  });

  factory VramSnapshotModel.fromJson(Map<String, dynamic> json) {
    return VramSnapshotModel(
      available: json['available'] as bool? ?? false,
      errorMessage: json['error_message'] as String?,
      totalMb: json['total_mb'] as int?,
      usedMb: json['used_mb'] as int?,
      freeMb: json['free_mb'] as int?,
      externalUsedMb: json['external_used_mb'] as int?,
      llamaServerUsedMb: json['llama_server_used_mb'] as int?,
      gpuUtilizationPct: json['gpu_utilization_pct'] as int?,
      sampledAtUnixMs: json['sampled_at_unix_ms'] as int?,
    );
  }

  Map<String, dynamic> toJson() => {
        'available': available,
        if (errorMessage != null) 'error_message': errorMessage,
        'total_mb': totalMb,
        'used_mb': usedMb,
        'free_mb': freeMb,
        'external_used_mb': externalUsedMb,
        'llama_server_used_mb': llamaServerUsedMb,
        'gpu_utilization_pct': gpuUtilizationPct,
        'sampled_at_unix_ms': sampledAtUnixMs,
      };
}

/// Rust-owned saved-versus-active state for runtime configuration.
class RuntimeConfigStatusModel {
  final int activeRevision;
  final int savedRevision;
  final String activeDataDir;
  final String savedDataDir;
  final String activeEmbeddingModelFile;
  final String savedEmbeddingModelFile;
  final int activeChunkSizeChars;
  final int savedChunkSizeChars;
  final int activeChunkOverlapChars;
  final int savedChunkOverlapChars;
  final bool activeInternetEnabled;
  final bool savedInternetEnabled;
  final double activeTrustWeight;
  final double savedTrustWeight;
  final bool replacementPending;
  final bool restartRequired;
  final String? pendingReason;

  const RuntimeConfigStatusModel({
    required this.activeRevision,
    required this.savedRevision,
    required this.activeDataDir,
    required this.savedDataDir,
    required this.activeEmbeddingModelFile,
    required this.savedEmbeddingModelFile,
    required this.activeChunkSizeChars,
    required this.savedChunkSizeChars,
    required this.activeChunkOverlapChars,
    required this.savedChunkOverlapChars,
    required this.activeInternetEnabled,
    required this.savedInternetEnabled,
    required this.activeTrustWeight,
    required this.savedTrustWeight,
    required this.replacementPending,
    required this.restartRequired,
    this.pendingReason,
  });

  factory RuntimeConfigStatusModel.fromJson(Map<String, dynamic> json) {
    T requiredValue<T>(String key) {
      final value = json[key];
      if (value is! T) {
        throw FormatException('Runtime status is missing valid "$key".');
      }
      return value;
    }

    int requiredInt(String key) {
      final value = json[key];
      if (value is! num) {
        throw FormatException('Runtime status is missing valid "$key".');
      }
      return value.toInt();
    }

    double requiredDouble(String key) {
      final value = json[key];
      if (value is! num) {
        throw FormatException('Runtime status is missing valid "$key".');
      }
      return value.toDouble();
    }

    final pendingReason = json['pending_reason'];
    if (pendingReason != null && pendingReason is! String) {
      throw const FormatException(
          'Runtime status has invalid "pending_reason".');
    }

    return RuntimeConfigStatusModel(
      activeRevision: requiredInt('active_revision'),
      savedRevision: requiredInt('saved_revision'),
      activeDataDir: requiredValue<String>('active_data_dir'),
      savedDataDir: requiredValue<String>('saved_data_dir'),
      activeEmbeddingModelFile:
          requiredValue<String>('active_embedding_model_file'),
      savedEmbeddingModelFile:
          requiredValue<String>('saved_embedding_model_file'),
      activeChunkSizeChars: requiredInt('active_chunk_size_chars'),
      savedChunkSizeChars: requiredInt('saved_chunk_size_chars'),
      activeChunkOverlapChars: requiredInt('active_chunk_overlap_chars'),
      savedChunkOverlapChars: requiredInt('saved_chunk_overlap_chars'),
      activeInternetEnabled: requiredValue<bool>('active_internet_enabled'),
      savedInternetEnabled: requiredValue<bool>('saved_internet_enabled'),
      activeTrustWeight: requiredDouble('active_trust_weight'),
      savedTrustWeight: requiredDouble('saved_trust_weight'),
      replacementPending: requiredValue<bool>('replacement_pending'),
      restartRequired: requiredValue<bool>('restart_required'),
      pendingReason: pendingReason as String?,
    );
  }
}

/// Daemon background service & hardware monitor settings.
class DaemonSettings {
  final bool autoSleepEnabled;
  final int sleepInactivityMinutes;
  final bool heavyLoadSleepEnabled;
  final int heavyLoadVramThresholdMb;
  final int vramRetryDelayMinutes;
  final bool autostartOnBoot;
  final bool startMinimized;

  const DaemonSettings({
    this.autoSleepEnabled = true,
    this.sleepInactivityMinutes = 5,
    this.heavyLoadSleepEnabled = true,
    this.heavyLoadVramThresholdMb = 4000,
    this.vramRetryDelayMinutes = 15,
    this.autostartOnBoot = false,
    this.startMinimized = false,
  });

  factory DaemonSettings.fromJson(Map<String, dynamic> json) {
    return DaemonSettings(
      autoSleepEnabled: json['auto_sleep_enabled'] as bool? ?? true,
      sleepInactivityMinutes: json['sleep_inactivity_minutes'] as int? ?? 5,
      heavyLoadSleepEnabled: json['heavy_load_sleep_enabled'] as bool? ?? true,
      heavyLoadVramThresholdMb:
          json['heavy_load_vram_threshold_mb'] as int? ?? 4000,
      vramRetryDelayMinutes: json['vram_retry_delay_minutes'] as int? ?? 15,
      autostartOnBoot: json['autostart_on_boot'] as bool? ?? false,
      startMinimized: json['start_minimized'] as bool? ?? false,
    );
  }

  Map<String, dynamic> toJson() => {
        'auto_sleep_enabled': autoSleepEnabled,
        'sleep_inactivity_minutes': sleepInactivityMinutes,
        'heavy_load_sleep_enabled': heavyLoadSleepEnabled,
        'heavy_load_vram_threshold_mb': heavyLoadVramThresholdMb,
        'vram_retry_delay_minutes': vramRetryDelayMinutes,
        'autostart_on_boot': autostartOnBoot,
        'start_minimized': startMinimized,
      };

  DaemonSettings copyWith({
    bool? autoSleepEnabled,
    int? sleepInactivityMinutes,
    bool? heavyLoadSleepEnabled,
    int? heavyLoadVramThresholdMb,
    int? vramRetryDelayMinutes,
    bool? autostartOnBoot,
    bool? startMinimized,
  }) {
    return DaemonSettings(
      autoSleepEnabled: autoSleepEnabled ?? this.autoSleepEnabled,
      sleepInactivityMinutes:
          sleepInactivityMinutes ?? this.sleepInactivityMinutes,
      heavyLoadSleepEnabled:
          heavyLoadSleepEnabled ?? this.heavyLoadSleepEnabled,
      heavyLoadVramThresholdMb:
          heavyLoadVramThresholdMb ?? this.heavyLoadVramThresholdMb,
      vramRetryDelayMinutes:
          vramRetryDelayMinutes ?? this.vramRetryDelayMinutes,
      autostartOnBoot: autostartOnBoot ?? this.autostartOnBoot,
      startMinimized: startMinimized ?? this.startMinimized,
    );
  }
}

/// Top-level Piertanova configuration for Flutter GUI.
class PiertanovaConfig {
  final String modelPath;
  final String modelFile;
  final int contextLength;
  final int activeVramBudgetMb;
  final double temperature;
  final String systemPrompt;
  final int maxTokens;
  final int explicitMemoryTokenCap;
  final bool conversationMemoryLearningEnabled;
  final bool disableThinking;
  final int thinkingLevel; // 1 (low/quick), 2 (medium), 3 (deep reasoning)
  final bool internetEnabled; // Internet / Web search kill switch
  final bool debugMode; // Optional full inference diagnostics
  final double trustWeight; // Deep-search trust-vs-relevance ranking weight
  final bool requireToolConfirmation;
  final bool safeMode;
  final bool allowExperimentalOverride;
  final bool startWithWindows;
  final String latchPosition; // 'right' (default), 'left', 'never'
  final String serverHost;
  final int serverPort;
  final String hotkeySummon;
  final String hotkeyDock;
  final DaemonSettings daemon;

  const PiertanovaConfig({
    this.modelPath = 'data/models',
    this.modelFile = 'gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf',
    this.serverHost = '127.0.0.1',
    this.serverPort = 8080,
    this.contextLength = 16384,
    this.activeVramBudgetMb = 3500,
    this.temperature = 0.7,
    this.systemPrompt =
        "You are Piertanova, a fast, accurate AI assistant with local inference and storage. Optional online tools are controlled by the user's enforced offline setting. When answering questions that require real-time time/date, search, files, or system operations, you MUST call the appropriate tool directly. NEVER narrate your planning steps or explain what you plan to do before calling a tool. Provide your conversational response only after receiving tool results.",
    this.maxTokens = 4096,
    this.explicitMemoryTokenCap = 512,
    this.conversationMemoryLearningEnabled = false,
    this.disableThinking = true,
    this.thinkingLevel = 2,
    this.internetEnabled = true,
    this.debugMode = false,
    this.trustWeight = 0.35,
    this.requireToolConfirmation = true,
    this.safeMode = false,
    this.allowExperimentalOverride = false,
    this.startWithWindows = false,
    this.latchPosition = 'right',
    this.hotkeySummon = 'Ctrl + Shift + Space',
    this.hotkeyDock = 'Ctrl + D',
    this.daemon = const DaemonSettings(),
  });

  factory PiertanovaConfig.fromJson(Map<String, dynamic> json) {
    return PiertanovaConfig(
      modelPath: json['model_path'] as String? ?? 'data/models',
      modelFile:
          json['model_file'] as String? ?? 'gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf',
      serverHost: json['server_host'] as String? ?? '127.0.0.1',
      serverPort: json['server_port'] as int? ?? 8080,
      contextLength: json['context_length'] as int? ?? 16384,
      activeVramBudgetMb: json['active_vram_budget_mb'] as int? ?? 3500,
      temperature: (json['temperature'] as num?)?.toDouble() ?? 0.7,
      systemPrompt: json['system_prompt'] as String? ??
          "You are Piertanova, a fast, accurate AI assistant with local inference and storage. Optional online tools are controlled by the user's enforced offline setting. When answering questions that require real-time time/date, search, files, or system operations, you MUST call the appropriate tool directly. NEVER narrate your planning steps or explain what you plan to do before calling a tool. Provide your conversational response only after receiving tool results.",
      maxTokens: json['max_tokens'] as int? ?? 4096,
      explicitMemoryTokenCap: json['explicit_memory_token_cap'] as int? ?? 512,
      conversationMemoryLearningEnabled:
          json['conversation_memory_learning_enabled'] as bool? ?? false,
      disableThinking: json['disable_thinking'] as bool? ?? true,
      thinkingLevel: json['thinking_level'] as int? ?? 2,
      internetEnabled: json['internet_enabled'] as bool? ?? true,
      debugMode: json['debug_mode'] as bool? ?? false,
      trustWeight: (json['trust_weight'] as num?)?.toDouble() ?? 0.35,
      requireToolConfirmation:
          json['require_tool_confirmation'] as bool? ?? true,
      safeMode: json['safe_mode'] as bool? ?? false,
      allowExperimentalOverride:
          json['allow_experimental_override'] as bool? ?? false,
      startWithWindows: json['start_with_windows'] as bool? ?? false,
      latchPosition: json['latch_position'] as String? ?? 'right',
      hotkeySummon: json['hotkey_summon'] as String? ?? 'Ctrl + Shift + Space',
      hotkeyDock: json['hotkey_dock'] as String? ?? 'Ctrl + D',
      daemon: json['daemon'] != null
          ? DaemonSettings.fromJson(json['daemon'] as Map<String, dynamic>)
          : const DaemonSettings(),
    );
  }

  Map<String, dynamic> toJson() => {
        'model_path': modelPath,
        'model_file': modelFile,
        'server_host': serverHost,
        'server_port': serverPort,
        'context_length': contextLength,
        'active_vram_budget_mb': activeVramBudgetMb,
        'temperature': temperature,
        'system_prompt': systemPrompt,
        'max_tokens': maxTokens,
        'explicit_memory_token_cap': explicitMemoryTokenCap,
        'conversation_memory_learning_enabled':
            conversationMemoryLearningEnabled,
        'disable_thinking': disableThinking,
        'thinking_level': thinkingLevel,
        'internet_enabled': internetEnabled,
        'debug_mode': debugMode,
        'trust_weight': trustWeight,
        'require_tool_confirmation': requireToolConfirmation,
        'safe_mode': safeMode,
        'allow_experimental_override': allowExperimentalOverride,
        'start_with_windows': startWithWindows,
        'latch_position': latchPosition,
        'hotkey_summon': hotkeySummon,
        'hotkey_dock': hotkeyDock,
        'daemon': daemon.toJson(),
      };

  PiertanovaConfig copyWith({
    String? modelPath,
    String? modelFile,
    String? serverHost,
    int? serverPort,
    int? contextLength,
    int? activeVramBudgetMb,
    double? temperature,
    String? systemPrompt,
    int? maxTokens,
    int? explicitMemoryTokenCap,
    bool? conversationMemoryLearningEnabled,
    bool? disableThinking,
    int? thinkingLevel,
    bool? internetEnabled,
    bool? debugMode,
    double? trustWeight,
    bool? requireToolConfirmation,
    bool? safeMode,
    bool? allowExperimentalOverride,
    bool? startWithWindows,
    String? latchPosition,
    String? hotkeySummon,
    String? hotkeyDock,
    DaemonSettings? daemon,
  }) {
    return PiertanovaConfig(
      modelPath: modelPath ?? this.modelPath,
      modelFile: modelFile ?? this.modelFile,
      serverHost: serverHost ?? this.serverHost,
      serverPort: serverPort ?? this.serverPort,
      contextLength: contextLength ?? this.contextLength,
      activeVramBudgetMb: activeVramBudgetMb ?? this.activeVramBudgetMb,
      temperature: temperature ?? this.temperature,
      systemPrompt: systemPrompt ?? this.systemPrompt,
      maxTokens: maxTokens ?? this.maxTokens,
      explicitMemoryTokenCap:
          explicitMemoryTokenCap ?? this.explicitMemoryTokenCap,
      conversationMemoryLearningEnabled: conversationMemoryLearningEnabled ??
          this.conversationMemoryLearningEnabled,
      disableThinking: disableThinking ?? this.disableThinking,
      thinkingLevel: thinkingLevel ?? this.thinkingLevel,
      internetEnabled: internetEnabled ?? this.internetEnabled,
      debugMode: debugMode ?? this.debugMode,
      trustWeight: trustWeight ?? this.trustWeight,
      requireToolConfirmation:
          requireToolConfirmation ?? this.requireToolConfirmation,
      safeMode: safeMode ?? this.safeMode,
      allowExperimentalOverride:
          allowExperimentalOverride ?? this.allowExperimentalOverride,
      startWithWindows: startWithWindows ?? this.startWithWindows,
      latchPosition: latchPosition ?? this.latchPosition,
      hotkeySummon: hotkeySummon ?? this.hotkeySummon,
      hotkeyDock: hotkeyDock ?? this.hotkeyDock,
      daemon: daemon ?? this.daemon,
    );
  }
}

/// A scheduled background task for display and management in Flutter GUI.
class ScheduledTaskModel {
  final String id;
  final String taskType; // "system_command", "agent_prompt", "reminder"
  final String scheduleType; // "once", "daily", "cron", "interval"
  final String scheduleExpr; // "14:00", "0 15 * * *", etc.
  final int nextRunAt; // UNIX timestamp (seconds)
  final String payload; // Shell command or prompt
  final String description;
  final bool enabled;
  final int createdAt;
  final int? lastRunAt;
  final String? lastStatus;
  final int runCount;
  final int? maxRuns;
  final String permissionPolicy;
  final String? lastRunStatus;
  final String? lastResult;
  final String? lastError;
  final String? lastTranscriptRef;
  final bool needsAttention;

  const ScheduledTaskModel({
    required this.id,
    required this.taskType,
    required this.scheduleType,
    required this.scheduleExpr,
    required this.nextRunAt,
    required this.payload,
    required this.description,
    this.enabled = true,
    required this.createdAt,
    this.lastRunAt,
    this.lastStatus,
    this.runCount = 0,
    this.maxRuns,
    this.permissionPolicy = 'bounded_local_reads',
    this.lastRunStatus,
    this.lastResult,
    this.lastError,
    this.lastTranscriptRef,
    this.needsAttention = false,
  });

  factory ScheduledTaskModel.fromJson(Map<String, dynamic> json) {
    return ScheduledTaskModel(
      id: json['id'] as String? ?? '',
      taskType: json['task_type'] as String? ?? 'system_command',
      scheduleType: json['schedule_type'] as String? ?? 'daily',
      scheduleExpr: json['schedule_expr'] as String? ?? '14:00',
      nextRunAt: (json['next_run_at'] as num?)?.toInt() ?? 0,
      payload: json['payload'] as String? ?? '',
      description: json['description'] as String? ?? '',
      enabled: json['enabled'] == true || json['enabled'] == 1,
      createdAt: (json['created_at'] as num?)?.toInt() ?? 0,
      lastRunAt: (json['last_run_at'] as num?)?.toInt(),
      lastStatus: json['last_status'] as String?,
      runCount: (json['run_count'] as num?)?.toInt() ?? 0,
      maxRuns: (json['max_runs'] as num?)?.toInt(),
      permissionPolicy:
          json['permission_policy'] as String? ?? 'bounded_local_reads',
      lastRunStatus: json['last_run_status'] as String?,
      lastResult: json['last_result'] as String?,
      lastError: json['last_error'] as String?,
      lastTranscriptRef: json['last_transcript_ref'] as String?,
      needsAttention: json['needs_attention'] == true,
    );
  }

  Map<String, dynamic> toJson() => {
        'id': id,
        'task_type': taskType,
        'schedule_type': scheduleType,
        'schedule_expr': scheduleExpr,
        'next_run_at': nextRunAt,
        'payload': payload,
        'description': description,
        'enabled': enabled,
        'created_at': createdAt,
        'last_run_at': lastRunAt,
        'last_status': lastStatus,
        'run_count': runCount,
        'max_runs': maxRuns,
        'permission_policy': permissionPolicy,
        'last_run_status': lastRunStatus,
        'last_result': lastResult,
        'last_error': lastError,
        'last_transcript_ref': lastTranscriptRef,
        'needs_attention': needsAttention,
      };
}
