import 'dart:async';
import '../models/session_model.dart';
import '../models/stream_event.dart';
import '../services/rust_bridge_service.dart';

/// Repository coordinating chat sessions, streaming tokens, tool approvals, and tree branching.
class ChatRepository {
  final RustBridgeService _bridge;

  ChatRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  /// Stream message tokens using the Rust-owned session context.
  Stream<StreamEvent> streamChat(
    String prompt, {
    String? sessionId,
    bool? enableThinking,
    int? thinkingLevel,
    bool? enableInternet,
  }) {
    return _bridge.sendMessageStream(
      prompt,
      sessionId: sessionId,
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

  int? get activeStreamId => _bridge.activeStreamId;

  /// Load persisted messages for the selected Rust session.
  Future<List<MessageRecord>> getSessionMessages(String sessionId) =>
      _bridge.getSessionMessages(sessionId);

  /// Get current session tree hierarchy.
  Future<List<SessionTreeNode>> getSessionTree(String sessionId) =>
      _bridge.getSessionTree(sessionId);

  /// Fetch real-time Context Budget stats.
  Future<ContextStats> getContextStats() => _bridge.getContextStats();

  /// List stored sessions.
  Future<List<SessionRecord>> listSessions() => _bridge.listSessions();

  /// Create new session.
  Future<SessionRecord> createSession([String? title]) =>
      _bridge.createSession(title);

  /// Rename a session and return the persisted record.
  Future<SessionRecord> renameSession(String sessionId, String title) =>
      _bridge.renameSession(sessionId, title);

  /// Permanently delete a session with the Rust-validated confirmation.
  Future<SessionDeleteResult> deleteSession(
    String sessionId,
    String confirmation,
  ) =>
      _bridge.deleteSession(sessionId, confirmation);

  /// Switch active session.
  Future<void> switchSession(String sessionId) =>
      _bridge.switchSession(sessionId);

  /// Branch session from message.
  Future<SessionRecord> branchSession(String messageId, [String? title]) =>
      _bridge.branchSession(messageId, title);
}
