import 'session_model.dart';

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
  final String? toolName;
  final Map<String, dynamic>? arguments;
  final String? output;
  final bool? success;
  final ContextStats? stats;
  final String? errorMessage;

  const StreamEvent({
    required this.type,
    this.delta,
    this.fullContent,
    this.requestId,
    this.toolName,
    this.arguments,
    this.output,
    this.success,
    this.stats,
    this.errorMessage,
  });

  factory StreamEvent.fromJson(Map<String, dynamic> json) {
    final typeStr = json['type'] as String? ?? 'Token';
    final payload = json['payload'];

    switch (typeStr) {
      case 'Token':
        return StreamEvent(
          type: StreamEventType.token,
          delta: payload is Map ? payload['delta'] : payload.toString(),
        );
      case 'ThoughtDelta':
        return StreamEvent(
          type: StreamEventType.thoughtDelta,
          delta: payload is Map ? payload['delta'] : payload.toString(),
        );
      case 'ToolApprovalRequired':
        return StreamEvent(
          type: StreamEventType.toolApprovalRequired,
          requestId: payload['request_id'] as String?,
          toolName: payload['tool_name'] as String?,
          arguments: payload['arguments'] is Map<String, dynamic>
              ? payload['arguments'] as Map<String, dynamic>
              : (payload['arguments'] != null
                  ? Map<String, dynamic>.from(payload['arguments'] as Map)
                  : null),
        );
      case 'ToolStarted':
        return StreamEvent(
          type: StreamEventType.toolStarted,
          toolName: payload['tool_name'] as String?,
          arguments: payload['arguments'] is Map<String, dynamic>
              ? payload['arguments'] as Map<String, dynamic>
              : (payload['arguments'] != null
                  ? Map<String, dynamic>.from(payload['arguments'] as Map)
                  : null),
        );
      case 'ToolFinished':
        return StreamEvent(
          type: StreamEventType.toolFinished,
          toolName: payload['tool_name'] as String?,
          output: payload['output'] as String?,
          success: payload['success'] as bool? ?? true,
        );
      case 'ContextUpdate':
        return StreamEvent(
          type: StreamEventType.contextUpdate,
          stats: payload['stats'] != null
              ? ContextStats.fromJson(payload['stats'] as Map<String, dynamic>)
              : null,
        );
      case 'Completed':
        return StreamEvent(
          type: StreamEventType.completed,
          fullContent:
              payload is Map ? payload['full_content'] : payload.toString(),
        );
      case 'Cancelled':
        return const StreamEvent(type: StreamEventType.cancelled);
      case 'Error':
        return StreamEvent(
          type: StreamEventType.error,
          errorMessage:
              payload is Map ? payload['message'] : payload.toString(),
        );
      default:
        return StreamEvent(
          type: StreamEventType.token,
          delta: json.toString(),
        );
    }
  }
}
