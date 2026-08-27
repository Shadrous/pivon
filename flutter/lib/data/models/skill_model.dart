/// Skill Manifest schema with security risk assessment.
class SkillManifest {
  final String name;
  final String version;
  final String description;
  final String? author;
  final List<String> tools;
  final List<String> permissions;
  final List<String> scripts;
  final String riskLevel; // "low", "medium", "high"
  final bool verified;
  final bool isInstalled;
  final String? installPath;

  const SkillManifest({
    required this.name,
    required this.version,
    required this.description,
    this.author,
    this.tools = const [],
    this.permissions = const [],
    this.scripts = const [],
    this.riskLevel = 'medium',
    this.verified = false,
    this.isInstalled = false,
    this.installPath,
  });

  factory SkillManifest.fromJson(Map<String, dynamic> json) {
    return SkillManifest(
      name: json['name'] as String? ?? 'unnamed_skill',
      version: json['version'] as String? ?? '1.0.0',
      description: json['description'] as String? ?? '',
      author: json['author'] as String?,
      tools: (json['tools'] as List<dynamic>?)
              ?.map((e) => e.toString())
              .toList() ??
          const [],
      permissions: (json['permissions'] as List<dynamic>?)
              ?.map((e) => e.toString())
              .toList() ??
          const [],
      scripts: (json['scripts'] as List<dynamic>?)
              ?.map((e) => e.toString())
              .toList() ??
          const [],
      riskLevel: json['risk_level'] as String? ?? 'medium',
      verified: json['verified'] as bool? ?? false,
      isInstalled: json['is_installed'] as bool? ?? false,
      installPath: json['install_path'] as String?,
    );
  }

  bool get isDangerous => riskLevel == 'high';
}
