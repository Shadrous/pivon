/// Hardware profile telemetry and safe context length bounds.
class HardwareProfile {
  final String gpuName;
  final int vramTotalMb;
  final int modelWeightMb;
  final List<int> safeContextSteps;
  final int safeLimit;
  final int defaultContext;
  final bool canOverride;

  const HardwareProfile({
    required this.gpuName,
    required this.vramTotalMb,
    required this.modelWeightMb,
    required this.safeContextSteps,
    required this.safeLimit,
    required this.defaultContext,
    this.canOverride = true,
  });

  factory HardwareProfile.fromJson(Map<String, dynamic> json) {
    return HardwareProfile(
      gpuName: json['gpu_name'] as String? ?? 'NVIDIA GPU (6 GB)',
      vramTotalMb: json['vram_total_mb'] as int? ?? 6144,
      modelWeightMb: json['model_weight_mb'] as int? ?? 2680,
      safeContextSteps: (json['safe_context_steps'] as List<dynamic>?)
              ?.map((e) => e as int)
              .toList() ??
          const [4096, 8192, 16384, 32768],
      safeLimit: json['safe_limit'] as int? ?? 32768,
      defaultContext: json['default_context'] as int? ?? 16384,
      canOverride: json['can_override'] as bool? ?? true,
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
  final int vramAllocatedMb;
  final int contextTokensUsed;
  final bool isSummarizing;
  final int safeLimitTokens;
  final bool isSleeping;

  const SystemStatus({
    required this.isModelLoaded,
    required this.activeStreamsCount,
    required this.vramAllocatedMb,
    required this.contextTokensUsed,
    required this.isSummarizing,
    required this.safeLimitTokens,
    this.isSleeping = false,
  });

  factory SystemStatus.fromJson(Map<String, dynamic> json) {
    return SystemStatus(
      isModelLoaded: json['is_model_loaded'] as bool? ?? true,
      activeStreamsCount: json['active_streams_count'] as int? ?? 0,
      vramAllocatedMb: json['vram_allocated_mb'] as int? ?? 3500,
      contextTokensUsed: json['context_tokens_used'] as int? ?? 0,
      isSummarizing: json['is_summarizing'] as bool? ?? false,
      safeLimitTokens: json['safe_limit_tokens'] as int? ?? 16384,
      isSleeping: json['is_sleeping'] as bool? ?? false,
    );
  }
}
