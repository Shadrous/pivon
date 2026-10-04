import '../models/skill_catalog_snapshot_model.dart';
import '../models/skill_model.dart';
import '../services/rust_bridge_service.dart';

/// Action boundary for the Rust-discovered skill store.
abstract interface class SkillsStoreRepository {
  Future<SkillCatalogSnapshotModel> scan();

  Future<void> install(SkillManifest skill);

  Future<bool> remove(SkillManifest skill);
}

/// Production adapter for the Rust-owned skill catalog and installation API.
class RustSkillsStoreRepository implements SkillsStoreRepository {
  final RustBridgeService _bridge;

  RustSkillsStoreRepository({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  @override
  Future<SkillCatalogSnapshotModel> scan() => _bridge.scanSkillCatalog();

  @override
  Future<void> install(SkillManifest skill) => _bridge.installSkill(skill);

  @override
  Future<bool> remove(SkillManifest skill) => _bridge.removeSkill(skill);
}
