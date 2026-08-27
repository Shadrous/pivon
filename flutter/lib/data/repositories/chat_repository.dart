import 'dart:async';
import '../models/session_model.dart';
import '../models/stream_event.dart';
import '../services/rust_bridge_service.dart';

/// Repository coordinating chat sessions, streaming tokens, tool approvals, and tree branching.
class ChatRepository {
  final RustBridgeService _bridge;

  ChatRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  /// Stream message tokens with options for thinking, history context, and internet toggles.
  Stream<StreamEvent> streamChat(
    String prompt, {
    String? sessionId,
    List<Map<String, dynamic>>? history,
    bool? enableThinking,
    int? thinkingLevel,
    bool? enableInternet,
  }) {
    return _bridge.sendMessageStream(
      prompt,
      sessionId: sessionId,
      history: history,
      enableThinking: enableThinking,
      thinkingLevel: thinkingLevel,
      enableInternet: enableInternet,
    );
  }

  /// Resolve human-in-the-loop tool approval.
  Future<void> approveTool(String requestId, bool approved) =>
      _bridge.approveTool(requestId, approved);

  /// Cancel active inference stream.
  Future<void> cancelStream(int streamId) => _bridge.cancelStream(streamId);

  /// Get current session tree hierarchy.
  Future<List<SessionTreeNode>> getSessionTree() => _bridge.getSessionTree();

  /// Fetch real-time Context Budget stats.
  Future<ContextStats> getContextStats(
          {List<Map<String, dynamic>>? messages,
          int? messageCount,
          int? estimatedTokens}) =>
      _bridge.getContextStats(
          messages: messages,
          messageCount: messageCount,
          estimatedTokens: estimatedTokens);

  /// List stored sessions.
  Future<List<SessionRecord>> listSessions() => _bridge.listSessions();

  /// Create new session.
  Future<SessionRecord> createSession([String? title]) =>
      _bridge.createSession(title);

  /// Switch active session.
  Future<void> switchSession(String sessionId) =>
      _bridge.switchSession(sessionId);

  /// Branch session from message.
  Future<SessionRecord> branchSession(String messageId, [String? title]) =>
      _bridge.branchSession(messageId, title);
}
