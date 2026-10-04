import 'session_model.dart';
import 'source_evidence_model.dart';

/// Types of stream events received from Rust core.
enum StreamEventType {
  token,
  thoughtDelta,
  toolApprovalRequired,
  toolStarted,
  toolFinished,
  contextUpdate,
  completed,
  cancelled,
  error,
}

/// Structured streaming event payload.
class StreamEvent {
  final StreamEventType type;
  final String? delta;
  final String? fullContent;
  final String? requestId;
  final String? toolCallId;
  final String? toolName;
  final Map<String, dynamic>? arguments;
  final String? output;
  final String? sourcesJson;
  final List<SourceEvidence> sources;
  final bool? success;
  final ContextStats? stats;
  final String? errorMessage;

  const StreamEvent({
    required this.type,
    this.delta,
    this.fullContent,
    this.requestId,
    this.toolCallId,
    this.toolName,
    this.arguments,
    this.output,
    this.sourcesJson,
    this.sources = const [],
    this.success,
    this.stats,
    this.errorMessage,
  });
}
