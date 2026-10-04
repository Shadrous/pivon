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
  final String? installationRoot;
  final String? displayName;
  final Map<String, dynamic>? source;
  final bool canUpdate;
  final bool canRemove;
  final String provenanceStatus;
  final String? contentHash;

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
    this.installationRoot,
    this.displayName,
    this.source,
    this.canUpdate = false,
    this.canRemove = false,
    this.provenanceStatus = 'local-unverified',
    this.contentHash,
  });

  factory SkillManifest.fromJson(Map<String, dynamic> json) {
    return SkillManifest(
      name: json['name'] as String? ?? '',
      version: json['version'] as String? ?? '',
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
      installationRoot: json['installation_root'] as String?,
      displayName: json['display_name'] as String?,
      source: (json['source'] as Map<dynamic, dynamic>?)
          ?.map((key, value) => MapEntry(key.toString(), value)),
      canUpdate: json['can_update'] as bool? ?? false,
      canRemove: json['can_remove'] as bool? ?? false,
      provenanceStatus:
          json['provenance_status'] as String? ?? 'local-unverified',
      contentHash: json['content_hash'] as String?,
    );
  }

  bool get isDangerous => riskLevel == 'high';
}
