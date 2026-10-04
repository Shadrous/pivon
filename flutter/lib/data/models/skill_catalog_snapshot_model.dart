import 'skill_model.dart';

enum SkillSourcePhase { missing, available, partial, unavailable, unknown }

class SkillSourceStatusModel {
  final String sourceId;
  final SkillSourcePhase phase;
  final int discoveredCount;

  /// Path-free explanation safe to show in the skills view.
  final String? error;

  const SkillSourceStatusModel({
    required this.sourceId,
    required this.phase,
    required this.discoveredCount,
    this.error,
  });

  String get displayName => switch (sourceId) {
        'user_skills' => 'User skill folder',
        'workspace_skills' => 'Workspace .agents skills',
        'workspace_legacy' => 'Workspace .skills fallback',
        _ => 'Skill source',
      };

  factory SkillSourceStatusModel.fromJson(Map<String, dynamic> json) {
    final source = json['source_id'];
    final phaseValue = json['phase'];
    final count = json['discovered_count'];
    final error = json['error'];
    if (source is! String ||
        phaseValue is! String ||
        count is! num ||
        count < 0 ||
        !count.isFinite ||
        (error != null && error is! String)) {
      throw const FormatException('Invalid skill source status');
    }
    return SkillSourceStatusModel(
      sourceId: source,
      phase: _sourcePhase(phaseValue),
      discoveredCount: count.toInt(),
      error: error as String?,
    );
  }
}

class SkillCatalogSnapshotModel {
  final List<SkillManifest> skills;
  final List<SkillSourceStatusModel> sources;

  const SkillCatalogSnapshotModel(
      {required this.skills, required this.sources});

  factory SkillCatalogSnapshotModel.fromJson(Map<String, dynamic> json) {
    final rawSkills = json['skills'];
    final rawSources = json['sources'];
    if (rawSkills is! List || rawSources is! List) {
      throw const FormatException('Invalid skill catalog snapshot');
    }
    return SkillCatalogSnapshotModel(
      skills: List<SkillManifest>.unmodifiable(rawSkills.map((item) {
        if (item is! Map) throw const FormatException('Invalid skill entry');
        return SkillManifest.fromJson(Map<String, dynamic>.from(item));
      })),
      sources: List<SkillSourceStatusModel>.unmodifiable(rawSources.map((item) {
        if (item is! Map) {
          throw const FormatException('Invalid skill source entry');
        }
        return SkillSourceStatusModel.fromJson(Map<String, dynamic>.from(item));
      })),
    );
  }
}

SkillSourcePhase _sourcePhase(String value) => switch (value) {
      'missing' => SkillSourcePhase.missing,
      'available' => SkillSourcePhase.available,
      'partial' => SkillSourcePhase.partial,
      'unavailable' => SkillSourcePhase.unavailable,
      _ => SkillSourcePhase.unknown,
    };
