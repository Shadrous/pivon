import '../models/skill_model.dart';
import '../services/rust_bridge_service.dart';

/// Repository managing skills discovery, security inspection, and 1-click install.
class SkillsRepository {
  final RustBridgeService _bridge;
  final Set<String> _pendingOperations = <String>{};

  SkillsRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  Future<List<SkillManifest>> scanSkills() => _bridge.scanSkills();

  Future<void> installSkill(SkillManifest skill) async {
    await _runOnce(skill, 'install', () => _bridge.installSkill(skill));
  }

  Future<bool> removeSkill(SkillManifest skill) async {
    return _runOnce(skill, 'remove', () => _bridge.removeSkill(skill));
  }

  Future<T> _runOnce<T>(
    SkillManifest skill,
    String operation,
    Future<T> Function() action,
  ) async {
    final identity = '$operation:${skill.installPath ?? skill.name}';
    if (!_pendingOperations.add(identity)) {
      throw StateError('${skill.name} already has an $operation in progress');
    }
    try {
      return await action();
    } finally {
      _pendingOperations.remove(identity);
    }
  }
}
