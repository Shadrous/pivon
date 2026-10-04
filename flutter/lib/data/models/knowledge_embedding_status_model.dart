/// Current state of the Rust-owned CPU embedding backend.
enum KnowledgeEmbeddingPhase { missing, starting, ready, failed, unknown }

class KnowledgeEmbeddingStatusModel {
  final KnowledgeEmbeddingPhase phase;
  final String? detail;

  const KnowledgeEmbeddingStatusModel({required this.phase, this.detail});

  factory KnowledgeEmbeddingStatusModel.fromJson(Object? value) {
    if (value is String) {
      return KnowledgeEmbeddingStatusModel(
        phase: _phaseFor(value),
      );
    }
    if (value is! Map || value.length != 1) {
      throw const FormatException('Invalid embedding backend status');
    }

    final entry = value.entries.single;
    final phase = _phaseFor(entry.key.toString());
    if (phase == KnowledgeEmbeddingPhase.unknown) {
      throw FormatException('Unknown embedding backend state: ${entry.key}');
    }
    final detail = entry.value is String ? entry.value as String : null;
    return KnowledgeEmbeddingStatusModel(phase: phase, detail: detail);
  }

  static KnowledgeEmbeddingPhase _phaseFor(String value) {
    switch (value.toLowerCase()) {
      case 'missing':
        return KnowledgeEmbeddingPhase.missing;
      case 'starting':
        return KnowledgeEmbeddingPhase.starting;
      case 'ready':
        return KnowledgeEmbeddingPhase.ready;
      case 'failed':
        return KnowledgeEmbeddingPhase.failed;
      default:
        return KnowledgeEmbeddingPhase.unknown;
    }
  }
}
