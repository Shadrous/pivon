/// Rust-owned first-run setup observations.
///
/// Null installation, running, and readiness values mean that setup did not
/// observe that property. They are kept nullable so an unknown state is never
/// shown as a negative result.
enum SetupDependencyState {
  notConfigured,
  missing,
  installed,
  stopped,
  starting,
  running,
  ready,
  failed,
  blockedOffline,
  unknown,
}

class SetupDependencyModel {
  final String id;
  final String label;
  final SetupDependencyState state;
  final bool configured;
  final String? configuredPath;
  final bool? installed;
  final bool? running;
  final bool? ready;
  final bool optional;
  final String? detail;

  const SetupDependencyModel({
    required this.id,
    required this.label,
    required this.state,
    required this.configured,
    required this.configuredPath,
    required this.installed,
    required this.running,
    required this.ready,
    required this.optional,
    required this.detail,
  });

  factory SetupDependencyModel.fromJson(Map<String, dynamic> json) {
    return SetupDependencyModel(
      id: _required<String>(json, 'id'),
      label: _required<String>(json, 'label'),
      state: SetupDependencyState.values.firstWhere(
        (state) => _setupStateName(state) == _required<String>(json, 'state'),
        orElse: () => SetupDependencyState.unknown,
      ),
      configured: _required<bool>(json, 'configured'),
      configuredPath: _optional<String>(json, 'configured_path'),
      installed: _optional<bool>(json, 'installed'),
      running: _optional<bool>(json, 'running'),
      ready: _optional<bool>(json, 'ready'),
      optional: _required<bool>(json, 'optional'),
      detail: _optional<String>(json, 'detail'),
    );
  }

  Map<String, dynamic> toJson() => {
        'id': id,
        'label': label,
        'state': _setupStateName(state),
        'configured': configured,
        'configured_path': configuredPath,
        'installed': installed,
        'running': running,
        'ready': ready,
        'optional': optional,
        'detail': detail,
      };
}

class SetupStatusModel {
  /// Engine serving the chat model (`llama_cpp`, `omlx`, `openai_compatible`).
  final String engineKind;
  final String embeddingEngineKind;
  final bool offlineMode;
  final bool localChatReady;
  final bool ragDependenciesReady;
  final SetupDependencyModel inferenceRuntime;
  final SetupDependencyModel inferenceModel;
  final SetupDependencyModel cpuEmbeddingModel;
  final SetupDependencyModel cpuEmbeddingBackend;
  final SetupDependencyModel searxng;
  final SetupDependencyModel mcpConfig;
  final List<SetupDependencyModel> mcpPrograms;

  const SetupStatusModel({
    this.engineKind = 'llama_cpp',
    this.embeddingEngineKind = 'llama_cpp',
    required this.offlineMode,
    required this.localChatReady,
    required this.ragDependenciesReady,
    required this.inferenceRuntime,
    required this.inferenceModel,
    required this.cpuEmbeddingModel,
    required this.cpuEmbeddingBackend,
    required this.searxng,
    required this.mcpConfig,
    required this.mcpPrograms,
  });

  factory SetupStatusModel.fromJson(Map<String, dynamic> json) {
    List<SetupDependencyModel> parseList(String key) {
      final value = json[key];
      if (value is! List) {
        throw FormatException('Setup status is missing valid "$key".');
      }
      return value
          .map((item) => SetupDependencyModel.fromJson(_object(item, key)))
          .toList(growable: false);
    }

    return SetupStatusModel(
      engineKind: _optional<String>(json, 'engine_kind') ?? 'llama_cpp',
      embeddingEngineKind:
          _optional<String>(json, 'embedding_engine_kind') ?? 'llama_cpp',
      offlineMode: _required<bool>(json, 'offline_mode'),
      localChatReady: _required<bool>(json, 'local_chat_ready'),
      ragDependenciesReady: _required<bool>(json, 'rag_dependencies_ready'),
      inferenceRuntime: SetupDependencyModel.fromJson(
          _object(json['inference_runtime'], 'inference_runtime')),
      inferenceModel: SetupDependencyModel.fromJson(
          _object(json['inference_model'], 'inference_model')),
      cpuEmbeddingModel: SetupDependencyModel.fromJson(
          _object(json['cpu_embedding_model'], 'cpu_embedding_model')),
      cpuEmbeddingBackend: SetupDependencyModel.fromJson(
          _object(json['cpu_embedding_backend'], 'cpu_embedding_backend')),
      searxng:
          SetupDependencyModel.fromJson(_object(json['searxng'], 'searxng')),
      mcpConfig: SetupDependencyModel.fromJson(
          _object(json['mcp_config'], 'mcp_config')),
      mcpPrograms: parseList('mcp_programs'),
    );
  }

  Map<String, dynamic> toJson() => {
        'engine_kind': engineKind,
        'embedding_engine_kind': embeddingEngineKind,
        'offline_mode': offlineMode,
        'local_chat_ready': localChatReady,
        'rag_dependencies_ready': ragDependenciesReady,
        'inference_runtime': inferenceRuntime.toJson(),
        'inference_model': inferenceModel.toJson(),
        'cpu_embedding_model': cpuEmbeddingModel.toJson(),
        'cpu_embedding_backend': cpuEmbeddingBackend.toJson(),
        'searxng': searxng.toJson(),
        'mcp_config': mcpConfig.toJson(),
        'mcp_programs': mcpPrograms.map((program) => program.toJson()).toList(),
      };
}

class SetupPathSelectionModel {
  final String inferenceRuntimePath;
  final String inferenceModelPath;
  final String cpuEmbeddingModelPath;

  const SetupPathSelectionModel({
    required this.inferenceRuntimePath,
    required this.inferenceModelPath,
    required this.cpuEmbeddingModelPath,
  });

  factory SetupPathSelectionModel.fromJson(Map<String, dynamic> json) =>
      SetupPathSelectionModel(
        inferenceRuntimePath: _required<String>(json, 'inference_runtime_path'),
        inferenceModelPath: _required<String>(json, 'inference_model_path'),
        cpuEmbeddingModelPath:
            _required<String>(json, 'cpu_embedding_model_path'),
      );

  Map<String, dynamic> toJson() => {
        'inference_runtime_path': inferenceRuntimePath,
        'inference_model_path': inferenceModelPath,
        'cpu_embedding_model_path': cpuEmbeddingModelPath,
      };
}

enum SetupModelPurpose { inference, embedding, unknown }

class SetupModelPreset {
  final String id;
  final String label;
  final SetupModelPurpose purpose;
  final String filename;
  final int expectedBytes;
  final String sha256;
  final bool installed;
  final String? installedPath;
  final bool selected;
  final String? selectedPath;
  final String? sourceUrl;

  const SetupModelPreset({
    required this.id,
    required this.label,
    required this.purpose,
    required this.filename,
    required this.expectedBytes,
    required this.sha256,
    required this.installed,
    required this.installedPath,
    required this.selected,
    required this.selectedPath,
    this.sourceUrl,
  });

  factory SetupModelPreset.fromJson(Map<String, dynamic> json) =>
      SetupModelPreset(
        id: _required<String>(json, 'id'),
        label: _required<String>(json, 'label'),
        purpose: switch (_required<String>(json, 'purpose')) {
          'inference' => SetupModelPurpose.inference,
          'embedding' => SetupModelPurpose.embedding,
          _ => SetupModelPurpose.unknown,
        },
        filename: _required<String>(json, 'filename'),
        expectedBytes: _required<int>(json, 'expectedBytes'),
        sha256: _required<String>(json, 'sha256'),
        installed: _required<bool>(json, 'installed'),
        installedPath: _optional<String>(json, 'installedPath'),
        selected: _required<bool>(json, 'selected'),
        selectedPath: _optional<String>(json, 'selectedPath'),
        sourceUrl: _optional<String>(json, 'sourceUrl'),
      );

  Map<String, dynamic> toJson() => {
        'id': id,
        'label': label,
        'purpose': switch (purpose) {
          SetupModelPurpose.inference => 'inference',
          SetupModelPurpose.embedding => 'embedding',
          SetupModelPurpose.unknown => 'unknown',
        },
        'filename': filename,
        'expectedBytes': expectedBytes,
        'sha256': sha256,
        'installed': installed,
        'installedPath': installedPath,
        'selected': selected,
        'selectedPath': selectedPath,
        'sourceUrl': sourceUrl,
      };
}

enum SetupModelDownloadPhase {
  starting,
  downloading,
  verifying,
  selecting,
  completed,
  canceled,
  failed,
  unknown,
}

extension SetupModelDownloadPhaseStatus on SetupModelDownloadPhase {
  bool get isTerminal => switch (this) {
        SetupModelDownloadPhase.completed ||
        SetupModelDownloadPhase.canceled ||
        SetupModelDownloadPhase.failed ||
        SetupModelDownloadPhase.unknown =>
          true,
        _ => false,
      };
}

class SetupModelDownloadStatus {
  final int operationId;
  final String presetId;
  final SetupModelDownloadPhase phase;
  final int receivedBytes;
  final int? totalBytes;
  final String? selectedPath;
  final String? detail;

  const SetupModelDownloadStatus({
    required this.operationId,
    required this.presetId,
    required this.phase,
    required this.receivedBytes,
    required this.totalBytes,
    required this.selectedPath,
    required this.detail,
  });

  factory SetupModelDownloadStatus.fromJson(Map<String, dynamic> json) =>
      SetupModelDownloadStatus(
        operationId: _required<int>(json, 'operationId'),
        presetId: _required<String>(json, 'presetId'),
        phase: switch (_required<String>(json, 'phase')) {
          'starting' => SetupModelDownloadPhase.starting,
          'downloading' => SetupModelDownloadPhase.downloading,
          'verifying' => SetupModelDownloadPhase.verifying,
          'selecting' => SetupModelDownloadPhase.selecting,
          'completed' => SetupModelDownloadPhase.completed,
          'canceled' => SetupModelDownloadPhase.canceled,
          'failed' => SetupModelDownloadPhase.failed,
          _ => SetupModelDownloadPhase.unknown,
        },
        receivedBytes: _required<int>(json, 'receivedBytes'),
        totalBytes: _optional<int>(json, 'totalBytes'),
        selectedPath: _optional<String>(json, 'selectedPath'),
        detail: _optional<String>(json, 'detail'),
      );

  Map<String, dynamic> toJson() => {
        'operationId': operationId,
        'presetId': presetId,
        'phase': switch (phase) {
          SetupModelDownloadPhase.starting => 'starting',
          SetupModelDownloadPhase.downloading => 'downloading',
          SetupModelDownloadPhase.verifying => 'verifying',
          SetupModelDownloadPhase.selecting => 'selecting',
          SetupModelDownloadPhase.completed => 'completed',
          SetupModelDownloadPhase.canceled => 'canceled',
          SetupModelDownloadPhase.failed => 'failed',
          SetupModelDownloadPhase.unknown => 'unknown',
        },
        'receivedBytes': receivedBytes,
        'totalBytes': totalBytes,
        'selectedPath': selectedPath,
        'detail': detail,
      };
}

Map<String, dynamic> _object(dynamic value, String key) {
  if (value is Map<String, dynamic>) return value;
  if (value is Map) return value.cast<String, dynamic>();
  throw FormatException('Setup status is missing valid "$key".');
}

T _required<T>(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is T) return value;
  throw FormatException('Setup status is missing valid "$key".');
}

T? _optional<T>(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value == null || value is T) return value as T?;
  throw FormatException('Setup status has invalid "$key".');
}

String _setupStateName(SetupDependencyState state) => switch (state) {
      SetupDependencyState.notConfigured => 'not_configured',
      SetupDependencyState.missing => 'missing',
      SetupDependencyState.installed => 'installed',
      SetupDependencyState.stopped => 'stopped',
      SetupDependencyState.starting => 'starting',
      SetupDependencyState.running => 'running',
      SetupDependencyState.ready => 'ready',
      SetupDependencyState.failed => 'failed',
      SetupDependencyState.blockedOffline => 'blocked_offline',
      SetupDependencyState.unknown => 'unknown',
    };
