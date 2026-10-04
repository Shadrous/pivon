import '../models/config_model.dart';
import '../models/hardware_model.dart';
import '../models/trust_domain_model.dart';
import '../services/rust_bridge_service.dart';

/// Repository managing application settings, hardware profiling, safe bounds, and daemon controls.
class SettingsRepository {
  final RustBridgeService _bridge;

  SettingsRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  PiertanovaConfig getConfig() => _bridge.getConfig();

  RuntimeConfigStatusModel getRuntimeConfigStatus() =>
      _bridge.getRuntimeConfigStatus();

  Future<void> saveConfig(PiertanovaConfig config) =>
      _bridge.saveConfig(config);

  Future<HardwareProfile> getHardwareProfile() => _bridge.getHardwareProfile();

  Future<SystemStatus> getSystemStatus() => _bridge.getSystemStatus();

  Future<VramSnapshotModel> getVramSnapshot() => _bridge.getVramSnapshot();

  Future<int> triggerSleep() => _bridge.triggerSleep();

  Future<int> triggerWake() => _bridge.triggerWake();

  Future<void> setAutostart(
          {required bool enabled, required bool startMinimized}) =>
      _bridge.setAutostart(enabled: enabled, startMinimized: startMinimized);

  Future<void> setAutostartRegistration(
          {required bool enabled, required bool startMinimized}) =>
      _bridge.setAutostartRegistration(
          enabled: enabled, startMinimized: startMinimized);

  Future<bool> isAutostartEnabled() => _bridge.isAutostartEnabled();

  Future<List<ScheduledTaskModel>> listScheduledTasks(
          {bool enabledOnly = false}) =>
      _bridge.listScheduledTasks(enabledOnly: enabledOnly);

  Future<List<ScheduledTaskModel>> getActiveAgentTasks() =>
      _bridge.getActiveAgentTasks();

  Future<String> scheduleTask({
    required String taskType,
    required String scheduleType,
    required String scheduleExpr,
    required String payload,
    required String description,
  }) =>
      _bridge.scheduleTask(
        taskType: taskType,
        scheduleType: scheduleType,
        scheduleExpr: scheduleExpr,
        payload: payload,
        description: description,
      );

  Future<bool> cancelScheduledTask(String taskId) =>
      _bridge.cancelScheduledTask(taskId);

  int estimateVramUsage(int contextLength, String kvQuant) =>
      _bridge.estimateVramUsage(contextLength, kvQuant);

  Future<List<TrustDomainModel>> listTrustedDomains({String? search}) =>
      _bridge.listTrustedDomains(search: search);

  Future<TrustDomainModel> rateSourceTrust(String domain, double score) =>
      _bridge.rateSourceTrust(domain, score);

  Future<bool> deleteTrustedDomain(String domain) =>
      _bridge.deleteTrustedDomain(domain);

  Future<int> resetTrustScores() => _bridge.resetTrustScores();
}
