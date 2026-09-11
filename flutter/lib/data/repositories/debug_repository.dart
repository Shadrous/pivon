import '../services/rust_bridge_service.dart';

/// Debug-only application operations kept out of the normal chat/settings flow.
class DebugRepository {
  final RustBridgeService _bridge;

  DebugRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  bool get enabled => _bridge.getDebugMode();

  Future<void> setEnabled(bool enabled) => _bridge.setDebugMode(enabled);

  Future<String> exportSessionLog({String? sessionId}) async {
    final selectedSession = sessionId ?? (await _bridge.getContextStats()).sessionId;
    return _bridge.exportDebugLogToDesktop(sessionId: selectedSession);
  }
}
