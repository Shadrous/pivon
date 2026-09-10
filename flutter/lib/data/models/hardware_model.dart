/// Hardware profile telemetry and safe context length bounds.
class HardwareProfile {
  final String gpuName;
  final bool telemetryAvailable;
  final int vramTotalMb;
  final int modelWeightMb;
  final List<int> safeContextSteps;
  final int safeLimit;
  final int defaultContext;
  final bool canOverride;

  const HardwareProfile({
    required this.gpuName,
    this.telemetryAvailable = false,
    required this.vramTotalMb,
    required this.modelWeightMb,
    required this.safeContextSteps,
    required this.safeLimit,
    required this.defaultContext,
    this.canOverride = false,
  });

  factory HardwareProfile.fromJson(Map<String, dynamic> json) {
    final telemetryAvailable = json['telemetry_available'] as bool? ?? false;
    return HardwareProfile(
      gpuName: json['gpu_name'] as String? ?? 'GPU telemetry unavailable',
      telemetryAvailable: telemetryAvailable,
      vramTotalMb:
          telemetryAvailable ? (json['vram_total_mb'] as int? ?? 0) : 0,
      modelWeightMb:
          telemetryAvailable ? (json['model_weight_mb'] as int? ?? 0) : 0,
      safeContextSteps: telemetryAvailable
          ? (json['safe_context_steps'] as List<dynamic>?)
                  ?.map((e) => e as int)
                  .toList() ??
              const []
          : const [],
      safeLimit: telemetryAvailable ? (json['safe_limit'] as int? ?? 0) : 0,
      defaultContext:
          telemetryAvailable ? (json['default_context'] as int? ?? 0) : 0,
      canOverride:
          telemetryAvailable && (json['can_override'] as bool? ?? false),
    );
  }

  /// Format safe context steps into human-readable labels (e.g. "16K").
  static String formatTokens(int tokens) {
    if (tokens >= 1024) {
      final k = tokens ~/ 1024;
      return '${k}K';
    }
    return '$tokens';
  }
}

/// Dynamic runtime system status.
class SystemStatus {
  final bool isModelLoaded;
  final int activeStreamsCount;
  final int? vramAllocatedMb;
  final int contextTokensUsed;
  final bool isSummarizing;
  final int safeLimitTokens;
  final bool isSleeping;
  final String lifecycleState;
  final String? lifecycleError;
  final int activeInferenceLeases;
  final String? storageError;

  const SystemStatus({
    required this.isModelLoaded,
    required this.activeStreamsCount,
    required this.vramAllocatedMb,
    required this.contextTokensUsed,
    required this.isSummarizing,
    required this.safeLimitTokens,
    this.isSleeping = false,
    this.lifecycleState = 'unloaded',
    this.lifecycleError,
    this.activeInferenceLeases = 0,
    this.storageError,
  });

  factory SystemStatus.fromJson(Map<String, dynamic> json) {
    return SystemStatus(
      isModelLoaded: json['is_model_loaded'] as bool? ?? false,
      activeStreamsCount: json['active_streams_count'] as int? ?? 0,
      vramAllocatedMb: json['vram_allocated_mb'] as int?,
      contextTokensUsed: json['context_tokens_used'] as int? ?? 0,
      isSummarizing: json['is_summarizing'] as bool? ?? false,
      safeLimitTokens: json['safe_limit_tokens'] as int? ?? 0,
      isSleeping: json['is_sleeping'] as bool? ?? false,
      lifecycleState: json['lifecycle_state'] as String? ?? 'unloaded',
      lifecycleError: json['lifecycle_error'] as String?,
      activeInferenceLeases: json['active_inference_leases'] as int? ?? 0,
      storageError: json['storage_error'] as String?,
    );
  }
}
