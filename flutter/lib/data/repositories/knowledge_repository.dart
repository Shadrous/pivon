import '../models/knowledge_embedding_status_model.dart';
import '../models/knowledge_ingestion_stats_model.dart';
import '../models/knowledge_search_result_model.dart';
import '../services/rust_bridge_service.dart';

/// Typed presentation boundary for Rust-owned indexing and semantic search.
abstract interface class KnowledgeRepository {
  Future<KnowledgeEmbeddingStatusModel> getEmbeddingBackendStatus();

  Future<KnowledgeIngestionStatsModel> indexFolder(String path);

  Future<List<KnowledgeSearchResultModel>> search(String query, {int topK = 5});
}

/// Production repository that forwards knowledge operations to Rust.
class RustKnowledgeRepository implements KnowledgeRepository {
  final RustBridgeService _service;

  RustKnowledgeRepository({RustBridgeService? service})
      : _service = service ?? RustBridgeService();

  @override
  Future<KnowledgeEmbeddingStatusModel> getEmbeddingBackendStatus() =>
      _service.getKnowledgeEmbeddingStatus();

  @override
  Future<KnowledgeIngestionStatsModel> indexFolder(String path) =>
      _service.indexKnowledgeFolder(path);

  @override
  Future<List<KnowledgeSearchResultModel>> search(String query,
          {int topK = 5}) =>
      _service.searchKnowledge(query, topK: topK);
}
