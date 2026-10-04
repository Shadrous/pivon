import '../models/config_model.dart';
import '../models/scheduled_task_run_model.dart';
import '../services/rust_bridge_service.dart';

/// Task operations and durable run history exposed by Rust.
abstract interface class ScheduledTasksRepository {
  Future<List<ScheduledTaskModel>> listTasks();

  Future<List<ScheduledTaskRunModel>> listRunHistory(String taskId);

  Future<bool> setEnabled(String taskId, bool enabled);

  Future<bool> cancel(String taskId);
}

/// Production adapter for Rust-owned scheduled tasks and durable run history.
class RustScheduledTasksRepository implements ScheduledTasksRepository {
  final RustBridgeService _bridge;

  RustScheduledTasksRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  @override
  Future<List<ScheduledTaskModel>> listTasks() => _bridge.listScheduledTasks();

  @override
  Future<List<ScheduledTaskRunModel>> listRunHistory(String taskId) =>
      _bridge.listScheduledTaskRunHistory(taskId);

  @override
  Future<bool> setEnabled(String taskId, bool enabled) =>
      _bridge.setScheduledTaskEnabled(taskId, enabled);

  @override
  Future<bool> cancel(String taskId) => _bridge.cancelScheduledTask(taskId);
}
