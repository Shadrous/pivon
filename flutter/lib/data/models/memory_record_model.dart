/// A stable memory visibility scope serialized by the Rust API.
class MemoryScopeModel {
  final String kind;
  final String? projectRoot;
  final String? sessionId;

  const MemoryScopeModel.global()
      : kind = 'global',
        projectRoot = null,
        sessionId = null;

  const MemoryScopeModel.project(this.projectRoot)
      : kind = 'project',
        sessionId = null;

  const MemoryScopeModel.session(this.sessionId)
      : kind = 'session',
        projectRoot = null;

  factory MemoryScopeModel.fromJson(Map<String, dynamic> json) {
    return switch (json['kind']) {
      'global' => const MemoryScopeModel.global(),
      'project' => MemoryScopeModel.project(json['project_root'] as String),
      'session' => MemoryScopeModel.session(json['session_id'] as String),
      final value => throw FormatException('Unknown memory scope: $value'),
    };
  }

  Map<String, dynamic> toJson() => {
        'kind': kind,
        if (projectRoot != null) 'project_root': projectRoot,
        if (sessionId != null) 'session_id': sessionId,
      };

  String get label => switch (kind) {
        'global' => 'Global',
        'project' => 'Project · $projectRoot',
        'session' => 'Session · $sessionId',
        _ => 'Unknown scope',
      };

  @override
  bool operator ==(Object other) =>
      other is MemoryScopeModel &&
      other.kind == kind &&
      other.projectRoot == projectRoot &&
      other.sessionId == sessionId;

  @override
  int get hashCode => Object.hash(kind, projectRoot, sessionId);
}

/// Presentation model for a Rust-owned durable explicit memory.
class MemoryRecordModel {
  final String id;
  final String? key;
  final String? text;
  final MemoryScopeModel scope;
  final String? sourceSessionId;
  final String? sourceMessageId;
  final String provenance;
  final String state;
  final int revision;
  final int createdAt;
  final int updatedAt;

  const MemoryRecordModel({
    required this.id,
    required this.key,
    required this.text,
    required this.scope,
    required this.sourceSessionId,
    required this.sourceMessageId,
    required this.provenance,
    required this.state,
    required this.revision,
    required this.createdAt,
    required this.updatedAt,
  });

  factory MemoryRecordModel.fromJson(Map<String, dynamic> json) {
    return MemoryRecordModel(
      id: json['id'] as String,
      key: json['key'] as String?,
      text: json['text'] as String?,
      scope: MemoryScopeModel.fromJson(
        Map<String, dynamic>.from(json['scope'] as Map),
      ),
      sourceSessionId: json['source_session_id'] as String?,
      sourceMessageId: json['source_message_id'] as String?,
      provenance: json['provenance'] as String,
      state: json['state'] as String,
      revision: json['revision'] as int,
      createdAt: json['created_at'] as int,
      updatedAt: json['updated_at'] as int,
    );
  }

  Map<String, dynamic> toJson() => {
        'id': id,
        'key': key,
        'text': text,
        'scope': scope.toJson(),
        'source_session_id': sourceSessionId,
        'source_message_id': sourceMessageId,
        'provenance': provenance,
        'state': state,
        'revision': revision,
        'created_at': createdAt,
        'updated_at': updatedAt,
      };

  String get sourceLabel {
    if (sourceSessionId == null && sourceMessageId == null) {
      return 'No conversation source';
    }
    final parts = <String>[];
    if (sourceSessionId != null) parts.add('session $sourceSessionId');
    if (sourceMessageId != null) parts.add('message $sourceMessageId');
    return 'Source · ${parts.join(' / ')}';
  }

  String get provenanceLabel => switch (provenance) {
        'explicit_user' => 'Added by you',
        'conversation' => 'Conversation candidate',
        'import' => 'Imported',
        _ => provenance,
      };
}
