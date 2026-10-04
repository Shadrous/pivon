import 'dart:convert';

/// Search evidence returned by Rust for one specific tool invocation.
class SourceEvidence {
  final String sourceId;
  final String url;
  final String title;
  final String snippet;
  final String domain;
  final String provider;
  final double relevanceScore;
  final double rankScore;
  final double domainPriorScore;
  final int legacyRatingCount;
  final int? domainPreference;
  final bool preferenceAvailable;

  const SourceEvidence({
    required this.sourceId,
    required this.url,
    required this.title,
    required this.snippet,
    required this.domain,
    required this.provider,
    required this.relevanceScore,
    required this.rankScore,
    required this.domainPriorScore,
    required this.legacyRatingCount,
    required this.domainPreference,
    required this.preferenceAvailable,
  });

  factory SourceEvidence.fromJson(Map<String, dynamic> json) => SourceEvidence(
        sourceId: json['source_id'] as String? ?? '',
        url: json['url'] as String? ?? '',
        title: json['title'] as String? ?? '',
        snippet: json['snippet'] as String? ?? '',
        domain: json['domain'] as String? ?? '',
        provider: json['provider'] as String? ?? '',
        relevanceScore: (json['relevance_score'] as num?)?.toDouble() ?? 0,
        rankScore: (json['rank_score'] as num?)?.toDouble() ?? 0,
        domainPriorScore: (json['domain_prior_score'] as num?)?.toDouble() ?? 0,
        legacyRatingCount: (json['legacy_rating_count'] as num?)?.toInt() ?? 0,
        domainPreference: (json['domain_preference'] as num?)?.toInt(),
        preferenceAvailable: json['preference_available'] == true,
      );

  static List<SourceEvidence> decodeList(String? json) {
    if (json == null || json.trim().isEmpty) return const [];
    final decoded = jsonDecode(json);
    if (decoded is! List) {
      throw const FormatException('Source evidence must be a JSON list.');
    }
    return List<SourceEvidence>.unmodifiable(decoded.map((item) {
      if (item is! Map) {
        throw const FormatException('Source evidence entry must be an object.');
      }
      return SourceEvidence.fromJson(Map<String, dynamic>.from(item));
    }));
  }

  SourceEvidence withDomainPreference(int? preference) => SourceEvidence(
        sourceId: sourceId,
        url: url,
        title: title,
        snippet: snippet,
        domain: domain,
        provider: provider,
        relevanceScore: relevanceScore,
        rankScore: rankScore,
        domainPriorScore: domainPriorScore,
        legacyRatingCount: legacyRatingCount,
        domainPreference: preference,
        preferenceAvailable: preferenceAvailable,
      );
}

/// Collect evidence attached to this assistant turn's actual tool call IDs.
List<SourceEvidence> sourcesForAssistantTurn(
  Map<String, dynamic> assistantMessage,
  List<Map<String, dynamic>> messages,
) {
  try {
    final currentIndex = messages.indexOf(assistantMessage);
    if (currentIndex < 0) return const [];
    final content = assistantMessage['content'] as String? ?? '';
    final currentCalls = assistantMessage['tool_calls_json'] as String?;
    // Keep protocol envelopes hidden; attach their evidence to the answer.
    if (content.trim().isEmpty && currentCalls != null) return const [];

    var firstInTurn = currentIndex;
    for (var index = currentIndex - 1; index >= 0; index--) {
      if (messages[index]['role'] == 'user') {
        firstInTurn = index + 1;
        break;
      }
      firstInTurn = index;
    }
    final direct =
        SourceEvidence.decodeList(assistantMessage['sources_json'] as String?);
    final callIds = <String>{};
    for (var index = firstInTurn; index <= currentIndex; index++) {
      final message = messages[index];
      if (message['role'] != 'assistant') continue;
      final toolCallsJson = message['tool_calls_json'] as String?;
      if (toolCallsJson == null || toolCallsJson.trim().isEmpty) continue;
      final decoded = jsonDecode(toolCallsJson);
      if (decoded is! List) continue;
      for (final call in decoded) {
        if (call is Map && call['id'] is String) {
          callIds.add(call['id'] as String);
        }
      }
    }
    final sources = <SourceEvidence>[...direct];
    for (var index = firstInTurn; index <= currentIndex; index++) {
      final message = messages[index];
      if (message['role'] != 'tool' ||
          !callIds.contains(message['tool_call_id'])) {
        continue;
      }
      sources.addAll(
          SourceEvidence.decodeList(message['sources_json'] as String?));
    }
    final seen = <String>{};
    return List.unmodifiable(sources.where((source) {
      final key = source.sourceId.isNotEmpty ? source.sourceId : source.url;
      return key.isNotEmpty && seen.add(key);
    }));
  } on FormatException {
    return const [];
  } on TypeError {
    return const [];
  }
}
