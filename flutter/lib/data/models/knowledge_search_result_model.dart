/// One Rust-ranked knowledge chunk returned by semantic search.
class KnowledgeSearchResultModel {
  final String chunkId;
  final String documentPath;
  final int chunkIndex;
  final int startLine;
  final int endLine;
  final double score;
  final String content;

  const KnowledgeSearchResultModel({
    required this.chunkId,
    required this.documentPath,
    required this.chunkIndex,
    required this.startLine,
    required this.endLine,
    required this.score,
    required this.content,
  });

  factory KnowledgeSearchResultModel.fromJson(Map<String, dynamic> json) {
    final score = json['score'];
    if (score is! num || !score.isFinite) {
      throw const FormatException('Invalid knowledge search score');
    }
    return KnowledgeSearchResultModel(
      chunkId: _requiredText(json, 'chunk_id'),
      documentPath: _requiredText(json, 'doc_path'),
      chunkIndex: _requiredCount(json, 'chunk_index'),
      startLine: _requiredCount(json, 'start_line'),
      endLine: _requiredCount(json, 'end_line'),
      score: score.toDouble(),
      content: _requiredText(json, 'content'),
    );
  }
}

String _requiredText(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! String) throw FormatException('Invalid search result: $key');
  return value;
}

int _requiredCount(Map<String, dynamic> json, String key) {
  final value = json[key];
  if (value is! num || value < 0 || !value.isFinite || value != value.toInt()) {
    throw FormatException('Invalid search result: $key');
  }
  return value.toInt();
}
