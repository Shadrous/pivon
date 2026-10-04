/// SQLite persisted session representation.
class SessionRecord {
  final String id;
  final String? parentSessionId;
  final String title;
  final bool isSummarizing;
  final int createdAt;
  final int updatedAt;

  const SessionRecord({
    required this.id,
    this.parentSessionId,
    required this.title,
    this.isSummarizing = false,
    required this.createdAt,
    required this.updatedAt,
  });

  factory SessionRecord.fromJson(Map<String, dynamic> json) {
    return SessionRecord(
      id: json['id'] as String,
      parentSessionId: json['parent_session_id'] as String?,
      title: json['title'] as String,
      isSummarizing:
          json['is_summarizing'] == 1 || json['is_summarizing'] == true,
      createdAt: json['created_at'] as int? ?? 0,
      updatedAt: json['updated_at'] as int? ?? 0,
    );
  }

  Map<String, dynamic> toJson() => {
        'id': id,
        'parent_session_id': parentSessionId,
        'title': title,
        'is_summarizing': isSummarizing ? 1 : 0,
        'created_at': createdAt,
        'updated_at': updatedAt,
      };
}

/// Result of a persisted session deletion and any cascade it performed.
class SessionDeleteResult {
  final String deletedSessionId;
  final String? replacementActiveSessionId;
  final int deletedSessionCount;
  final int deletedMessageCount;
  final int deletedSummaryCount;
  final int deletedMemoryCount;

  const SessionDeleteResult({
    required this.deletedSessionId,
    required this.replacementActiveSessionId,
    required this.deletedSessionCount,
    required this.deletedMessageCount,
    required this.deletedSummaryCount,
    required this.deletedMemoryCount,
  });

  factory SessionDeleteResult.fromJson(Map<String, dynamic> json) =>
      SessionDeleteResult(
        deletedSessionId: json['deleted_session_id'] as String,
        replacementActiveSessionId:
            json['replacement_active_session_id'] as String?,
        deletedSessionCount: json['deleted_session_count'] as int? ?? 0,
        deletedMessageCount: json['deleted_message_count'] as int? ?? 0,
        deletedSummaryCount: json['deleted_summary_count'] as int? ?? 0,
        deletedMemoryCount: json['deleted_memory_count'] as int? ?? 0,
      );
}

/// Node in the branching session graph.
class SessionTreeNode {
  final String id;
  final String title;
  final int messageCount;
  final List<SessionTreeNode> children;

  const SessionTreeNode({
    required this.id,
    required this.title,
    required this.messageCount,
    this.children = const [],
  });

  factory SessionTreeNode.fromJson(Map<String, dynamic> json) {
    return SessionTreeNode(
      id: json['id'] as String,
      title: json['title'] as String,
      messageCount: json['message_count'] as int? ?? 0,
      children: (json['children'] as List<dynamic>?)
              ?.map((c) => SessionTreeNode.fromJson(c as Map<String, dynamic>))
              .toList() ??
          const [],
    );
  }
}

/// Message in a session.
class MessageRecord {
  final String id;
  final String sessionId;
  final String? parentMessageId;
  final String role;
  final String? content;
  final String? name;
  final String? toolCallId;
  final String? toolCallsJson;
  final String? sourcesJson;
  final int tokenCount;
  final int createdAt;

  const MessageRecord({
    required this.id,
    required this.sessionId,
    this.parentMessageId,
    required this.role,
    this.content,
    this.name,
    this.toolCallId,
    this.toolCallsJson,
    this.sourcesJson,
    required this.tokenCount,
    required this.createdAt,
  });

  factory MessageRecord.fromJson(Map<String, dynamic> json) {
    return MessageRecord(
      id: json['id'] as String,
      sessionId: json['session_id'] as String,
      parentMessageId: json['parent_message_id'] as String?,
      role: json['role'] as String,
      content: json['content'] as String?,
      name: json['name'] as String?,
      toolCallId: json['tool_call_id'] as String?,
      toolCallsJson: json['tool_calls_json'] as String?,
      sourcesJson: json['sources_json'] as String?,
      tokenCount: json['token_count'] as int? ?? 0,
      createdAt: json['created_at'] as int? ?? 0,
    );
  }
}

/// Real-time Context Budget and Memory stats.
class ContextStats {
  final String sessionId;
  final String sessionTitle;
  final bool isSummarizing;
  final int totalContext;
  final int generationReserve;
  final int totalBranchMessages;
  final int includedHistoryMessages;
  final bool requestAccounted;
  final int effectiveGenerationReserve;
  final int requestFramingTokens;
  final int requestInputTokens;
  final int requestTotalTokens;
  final bool requestFitsContext;
  final int systemTokens;
  final int toolSchemaTokens;
  final int skillsTokens;
  final int convoTokens;
  final int summaryTokens;
  final int injectedTokens;
  final int assembledTokens;
  final int injectedMemoryChunks;
  final int summaryCount;

  const ContextStats({
    required this.sessionId,
    required this.sessionTitle,
    required this.isSummarizing,
    required this.totalContext,
    required this.generationReserve,
    required this.totalBranchMessages,
    this.includedHistoryMessages = 0,
    this.requestAccounted = false,
    this.effectiveGenerationReserve = 0,
    this.requestFramingTokens = 0,
    this.requestInputTokens = 0,
    this.requestTotalTokens = 0,
    this.requestFitsContext = true,
    this.systemTokens = 0,
    this.toolSchemaTokens = 0,
    this.skillsTokens = 0,
    this.convoTokens = 0,
    this.summaryTokens = 0,
    this.injectedTokens = 0,
    required this.assembledTokens,
    required this.injectedMemoryChunks,
    required this.summaryCount,
  });

  factory ContextStats.fromJson(Map<String, dynamic> json) {
    return ContextStats(
      sessionId: json['session_id'] as String? ?? '',
      sessionTitle: json['session_title'] as String? ?? '',
      isSummarizing: json['is_summarizing'] as bool? ?? false,
      totalContext: json['total_context'] as int? ?? 0,
      generationReserve: json['generation_reserve'] as int? ?? 0,
      totalBranchMessages: json['total_branch_messages'] as int? ?? 0,
      includedHistoryMessages: json['included_history_messages'] as int? ?? 0,
      requestAccounted: json['request_accounted'] as bool? ?? false,
      effectiveGenerationReserve:
          json['effective_generation_reserve'] as int? ?? 0,
      requestFramingTokens: json['request_framing_tokens'] as int? ?? 0,
      requestInputTokens: json['request_input_tokens'] as int? ?? 0,
      requestTotalTokens: json['request_total_tokens'] as int? ?? 0,
      requestFitsContext: json['request_fits_context'] as bool? ?? true,
      systemTokens: json['system_tokens'] as int? ?? 0,
      toolSchemaTokens: json['tool_schema_tokens'] as int? ?? 0,
      skillsTokens: json['skills_tokens'] as int? ?? 0,
      convoTokens: json['convo_tokens'] as int? ?? 0,
      summaryTokens: json['summary_tokens'] as int? ?? 0,
      injectedTokens: json['injected_tokens'] as int? ?? 0,
      assembledTokens: json['assembled_tokens'] as int? ?? 0,
      injectedMemoryChunks: json['injected_memory_chunks'] as int? ?? 0,
      summaryCount: json['summary_count'] as int? ?? 0,
    );
  }

  /// Ratio of used context window (0.0 to 1.0)
  double get utilizationRatio =>
      totalContext > 0 ? (assembledTokens / totalContext).clamp(0.0, 1.0) : 0.0;
}
