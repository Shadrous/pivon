/// Result returned by Rust after indexing one folder.
class KnowledgeIngestionStatsModel {
  final int filesIndexed;
  final int filesSkipped;
  final int chunksCreated;
  final int filesRemoved;
  final int filesFailed;
  final List<String> failures;
  final int elapsedMs;

  const KnowledgeIngestionStatsModel({
    required this.filesIndexed,
    required this.filesSkipped,
    required this.chunksCreated,
    required this.filesRemoved,
    required this.filesFailed,
    required this.failures,
    required this.elapsedMs,
  });

  factory KnowledgeIngestionStatsModel.fromJson(Map<String, dynamic> json) {
    final failures = json['failures'];
    if (failures is! List || failures.any((item) => item is! String)) {
      throw const FormatException('Invalid indexing failure details');
    }
    return KnowledgeIngestionStatsModel(
      filesIndexed: _count(json, 'files_indexed'),
      filesSkipped: _count(json, 'files_skipped'),
      chunksCreated: _count(json, 'chunks_created'),
      filesRemoved: _count(json, 'files_removed'),
      filesFailed: _count(json, 'files_failed'),
      failures: List<String>.unmodifiable(failures.cast<String>()),
      elapsedMs: _count(json, 'elapsed_ms'),
    );
  }

  bool get hasPartialFailures => filesFailed > 0 || failures.isNotEmpty;
}

int _count(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! num || value < 0 || !value.isFinite || value != value.toInt()) {
    throw FormatException('Invalid indexing count: $key');
  }
  return value.toInt();
}
