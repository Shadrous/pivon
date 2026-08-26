import '../models/skill_model.dart';
import '../services/rust_bridge_service.dart';

/// Repository managing skills discovery, security inspection, and 1-click install.
class SkillsRepository {
  final RustBridgeService _bridge;

  SkillsRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  Future<List<SkillManifest>> scanSkills() => _bridge.scanSkills();

  Future<void> installSkill(SkillManifest skill) => _bridge.installSkill(skill);
}
