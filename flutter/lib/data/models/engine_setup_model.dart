/// Rust-owned engine and model selection for Setup and Settings.
///
/// Rust decides compatibility; these models only carry its answers so the UI
/// can prompt with the exact reason and the resolutions Rust offers.
library;

const engineLlamaCpp = 'llama_cpp';
const engineOmlx = 'omlx';
const engineOpenaiCompatible = 'openai_compatible';

class EngineInstallInfo {
  final List<String> commands;
  final bool prerequisitesMet;
  final String? prerequisiteDetail;

  const EngineInstallInfo({
    required this.commands,
    required this.prerequisitesMet,
    this.prerequisiteDetail,
  });

  factory EngineInstallInfo.fromJson(Map<String, dynamic> json) =>
      EngineInstallInfo(
        commands: _stringList(json, 'commands'),
        prerequisitesMet: _required<bool>(json, 'prerequisites_met'),
        prerequisiteDetail: json['prerequisite_detail'] as String?,
      );
}

class EngineOption {
  final String kind;
  final String displayName;
  final bool managed;
  final bool available;
  final bool? installed;
  final String? installedPath;
  final List<String> formats;

  /// `file` (GGUF), `folder` (MLX) or `name` (external server).
  final String modelSelection;
  final EngineInstallInfo? install;
  final String detail;

  const EngineOption({
    required this.kind,
    required this.displayName,
    required this.managed,
    required this.available,
    required this.installed,
    required this.installedPath,
    required this.formats,
    required this.modelSelection,
    required this.install,
    required this.detail,
  });

  bool get needsInstall => managed && available && installed == false;

  factory EngineOption.fromJson(Map<String, dynamic> json) => EngineOption(
        kind: _required<String>(json, 'kind'),
        displayName: _required<String>(json, 'display_name'),
        managed: _required<bool>(json, 'managed'),
        available: _required<bool>(json, 'available'),
        installed: json['installed'] as bool?,
        installedPath: json['installed_path'] as String?,
        formats: _stringList(json, 'formats'),
        modelSelection: _required<String>(json, 'model_selection'),
        install: json['install'] is Map
            ? EngineInstallInfo.fromJson(
                Map<String, dynamic>.from(json['install'] as Map))
            : null,
        detail: _required<String>(json, 'detail'),
      );
}

class EngineSelection {
  final String kind;
  final String embeddingKind;
  final String chatModelPath;
  final String embeddingModelPath;

  const EngineSelection({
    required this.kind,
    required this.embeddingKind,
    required this.chatModelPath,
    required this.embeddingModelPath,
  });

  EngineSelection copyWith({
    String? kind,
    String? embeddingKind,
    String? chatModelPath,
    String? embeddingModelPath,
  }) =>
      EngineSelection(
        kind: kind ?? this.kind,
        embeddingKind: embeddingKind ?? this.embeddingKind,
        chatModelPath: chatModelPath ?? this.chatModelPath,
        embeddingModelPath: embeddingModelPath ?? this.embeddingModelPath,
      );

  factory EngineSelection.fromJson(Map<String, dynamic> json) =>
      EngineSelection(
        kind: _required<String>(json, 'kind'),
        embeddingKind: _required<String>(json, 'embedding_kind'),
        chatModelPath: _required<String>(json, 'chat_model_path'),
        embeddingModelPath: json['embedding_model_path'] as String? ?? '',
      );

  Map<String, dynamic> toJson() => {
        'kind': kind,
        'embedding_kind': embeddingKind,
        'chat_model_path': chatModelPath,
        'embedding_model_path': embeddingModelPath,
      };

  @override
  bool operator ==(Object other) =>
      other is EngineSelection &&
      other.kind == kind &&
      other.embeddingKind == embeddingKind &&
      other.chatModelPath == chatModelPath &&
      other.embeddingModelPath == embeddingModelPath;

  @override
  int get hashCode =>
      Object.hash(kind, embeddingKind, chatModelPath, embeddingModelPath);
}

/// One choice Rust offers for an incompatibility.
class EngineResolution {
  /// `switch_engine`, `add_engine_for_role`, `choose_another_model` or
  /// `use_engine_for_both`.
  final String kind;
  final String? engine;
  final String? role;
  final String description;

  const EngineResolution({
    required this.kind,
    required this.description,
    this.engine,
    this.role,
  });

  factory EngineResolution.fromJson(Map<String, dynamic> json) =>
      EngineResolution(
        kind: _required<String>(json, 'kind'),
        engine: json['engine'] as String?,
        role: json['role'] as String?,
        description: _required<String>(json, 'description'),
      );

  /// Apply this choice to `selection` for an issue in `issueRole`.
  /// `choose_another_model` changes nothing here; the UI opens a picker.
  EngineSelection applyTo(EngineSelection selection, String issueRole) {
    switch (kind) {
      case 'switch_engine':
      case 'add_engine_for_role':
        final targetRole = role ?? issueRole;
        return targetRole == 'embedding'
            ? selection.copyWith(embeddingKind: engine)
            : selection.copyWith(kind: engine);
      case 'use_engine_for_both':
        return selection.copyWith(kind: engine, embeddingKind: engine);
      default:
        return selection;
    }
  }
}

class EngineCompatibilityIssue {
  /// `chat` or `embedding`.
  final String role;
  final String engine;
  final String modelPath;
  final String reason;
  final List<EngineResolution> resolutions;

  const EngineCompatibilityIssue({
    required this.role,
    required this.engine,
    required this.modelPath,
    required this.reason,
    required this.resolutions,
  });

  factory EngineCompatibilityIssue.fromJson(Map<String, dynamic> json) =>
      EngineCompatibilityIssue(
        role: _required<String>(json, 'role'),
        engine: _required<String>(json, 'engine'),
        modelPath: _required<String>(json, 'model_path'),
        reason: _required<String>(json, 'reason'),
        resolutions: _objectList(json, 'resolutions')
            .map(EngineResolution.fromJson)
            .toList(growable: false),
      );
}

class EngineSetup {
  final List<EngineOption> options;
  final EngineSelection selection;
  final List<EngineCompatibilityIssue> issues;

  const EngineSetup({
    required this.options,
    required this.selection,
    required this.issues,
  });

  EngineOption? option(String kind) {
    for (final option in options) {
      if (option.kind == kind) return option;
    }
    return null;
  }

  factory EngineSetup.fromJson(Map<String, dynamic> json) => EngineSetup(
        options: _objectList(json, 'options')
            .map(EngineOption.fromJson)
            .toList(growable: false),
        selection: EngineSelection.fromJson(
            Map<String, dynamic>.from(json['selection'] as Map)),
        issues: _objectList(json, 'issues')
            .map(EngineCompatibilityIssue.fromJson)
            .toList(growable: false),
      );
}

class EngineSaveResult {
  final bool saved;
  final List<EngineCompatibilityIssue> issues;
  final EngineSelection selection;

  const EngineSaveResult({
    required this.saved,
    required this.issues,
    required this.selection,
  });

  factory EngineSaveResult.fromJson(Map<String, dynamic> json) =>
      EngineSaveResult(
        saved: _required<bool>(json, 'saved'),
        issues: _objectList(json, 'issues')
            .map(EngineCompatibilityIssue.fromJson)
            .toList(growable: false),
        selection: EngineSelection.fromJson(
            Map<String, dynamic>.from(json['selection'] as Map)),
      );
}

enum EngineInstallPhase { running, completed, failed, cancelled }

class EngineInstallStatus {
  final int operationId;
  final String engine;
  final EngineInstallPhase phase;
  final String? currentCommand;
  final List<String> logTail;
  final String? error;
  final String? installedPath;

  const EngineInstallStatus({
    required this.operationId,
    required this.engine,
    required this.phase,
    required this.currentCommand,
    required this.logTail,
    required this.error,
    required this.installedPath,
  });

  bool get isTerminal => phase != EngineInstallPhase.running;

  factory EngineInstallStatus.fromJson(Map<String, dynamic> json) =>
      EngineInstallStatus(
        operationId: _required<int>(json, 'operation_id'),
        engine: _required<String>(json, 'engine'),
        phase: EngineInstallPhase.values.firstWhere(
          (phase) => phase.name == json['phase'],
          orElse: () => EngineInstallPhase.failed,
        ),
        currentCommand: json['current_command'] as String?,
        logTail: _stringList(json, 'log_tail'),
        error: json['error'] as String?,
        installedPath: json['installed_path'] as String?,
      );
}

T _required<T>(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! T) {
    throw FormatException('Engine setup is missing valid "$key".');
  }
  return value;
}

List<String> _stringList(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! List) return const [];
  return value.whereType<String>().toList(growable: false);
}

List<Map<String, dynamic>> _objectList(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! List) return const [];
  return value
      .whereType<Map>()
      .map((item) => Map<String, dynamic>.from(item))
      .toList(growable: false);
}
