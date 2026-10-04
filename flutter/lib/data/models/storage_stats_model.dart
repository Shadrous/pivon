/// Data model representing database and vector storage telemetry.
class StorageStatsModel {
  final int documentCount;
  final int chunkCount;
  final int sessionCount;
  final int messageCount;
  final int summaryCount;
  final int trustDomainCount;
  final int scheduledTaskCount;
  final int memoryCount;
  final int databaseSizeBytes;

  const StorageStatsModel({
    this.documentCount = 0,
    this.chunkCount = 0,
    this.sessionCount = 0,
    this.messageCount = 0,
    this.summaryCount = 0,
    this.trustDomainCount = 0,
    this.scheduledTaskCount = 0,
    this.memoryCount = 0,
    this.databaseSizeBytes = 0,
  });

  factory StorageStatsModel.fromJson(Map<String, dynamic> json) {
    return StorageStatsModel(
      documentCount: json['document_count'] as int? ?? 0,
      chunkCount: json['chunk_count'] as int? ?? 0,
      sessionCount: json['session_count'] as int? ?? 0,
      messageCount: json['message_count'] as int? ?? 0,
      summaryCount: json['summary_count'] as int? ?? 0,
      trustDomainCount: json['trust_domain_count'] as int? ?? 0,
      scheduledTaskCount: json['scheduled_task_count'] as int? ?? 0,
      // This field distinguishes a current storage DTO from an older or
      // malformed response; the caller should surface that as unavailable.
      memoryCount: json['memory_count'] as int,
      databaseSizeBytes: json['database_size_bytes'] as int? ?? 0,
    );
  }

  Map<String, dynamic> toJson() {
    return {
      'document_count': documentCount,
      'chunk_count': chunkCount,
      'session_count': sessionCount,
      'message_count': messageCount,
      'summary_count': summaryCount,
      'trust_domain_count': trustDomainCount,
      'scheduled_task_count': scheduledTaskCount,
      'memory_count': memoryCount,
      'database_size_bytes': databaseSizeBytes,
    };
  }

  String get formattedDatabaseSize {
    if (databaseSizeBytes < 1024) {
      return '$databaseSizeBytes B';
    } else if (databaseSizeBytes < 1024 * 1024) {
      return '${(databaseSizeBytes / 1024).toStringAsFixed(1)} KB';
    } else {
      return '${(databaseSizeBytes / (1024 * 1024)).toStringAsFixed(2)} MB';
    }
  }
}
