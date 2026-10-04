import 'package:flutter/material.dart';
import 'package:piertanova/data/models/skill_catalog_snapshot_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/repositories/skills_store_repository.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/features/skills/widgets/skill_manifest_dialog.dart';
import 'package:piertanova/ui/features/skills/widgets/skills_store_components.dart';

enum _SkillFilter { all, installed, available }

/// Skill discovery and installation view backed by the Rust skill catalog.
class SkillsStorePanel extends StatefulWidget {
  final SkillsStoreRepository repository;

  const SkillsStorePanel({super.key, required this.repository});

  @override
  State<SkillsStorePanel> createState() => _SkillsStorePanelState();
}

class _SkillsStorePanelState extends State<SkillsStorePanel> {
  SkillCatalogSnapshotModel? _snapshot;
  String? _loadError;
  final Map<String, _FailedSkillOperation> _operationErrors =
      <String, _FailedSkillOperation>{};
  final Set<String> _pendingOperations = <String>{};
  final Set<String> _openingInspections = <String>{};
  _SkillFilter _filter = _SkillFilter.all;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _scan();
  }

  Future<void> _scan() async {
    if (!mounted || (_loading && _snapshot != null)) return;
    setState(() {
      _loading = true;
      _loadError = null;
    });
    try {
      final snapshot = await widget.repository.scan();
      if (mounted) {
        setState(() {
          _snapshot = snapshot;
          _operationErrors.clear();
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() => _loadError =
            'Could not refresh skills: ${_safeSkillErrorDetail(error)}');
      }
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  List<SkillManifest> get _visibleSkills {
    final skills = _snapshot?.skills ?? const <SkillManifest>[];
    return skills.where((skill) {
      return switch (_filter) {
        _SkillFilter.all => true,
        _SkillFilter.installed => skill.isInstalled,
        _SkillFilter.available => !skill.isInstalled,
      };
    }).toList(growable: false);
  }

  Future<void> _inspect(SkillManifest skill) async {
    final identity = skill.installPath ?? skill.name;
    if (!_openingInspections.add(identity)) return;
    try {
      await showDialog<void>(
        context: context,
        builder: (context) => SkillManifestDialog(
          skill: skill,
          onInstall: () => _runOperation(skill, 'install'),
          onRemove:
              skill.canRemove ? () => _runOperation(skill, 'remove') : null,
        ),
      );
    } finally {
      _openingInspections.remove(identity);
    }
  }

  Future<void> _runOperation(SkillManifest skill, String operation) async {
    final key = '$operation:${skill.installPath ?? skill.name}';
    if (!_pendingOperations.add(key)) return;
    if (mounted) {
      setState(() {
        _operationErrors.remove(key);
      });
    }
    try {
      if (operation == 'install') {
        await widget.repository.install(skill);
      } else {
        final removed = await widget.repository.remove(skill);
        if (!removed) throw StateError('Rust did not remove this skill');
      }
      await _scanAfterOperation();
    } catch (error) {
      if (mounted) {
        setState(() => _operationErrors[key] = _FailedSkillOperation(
              skill: skill,
              operation: operation,
              error: _skillOperationError(operation, skill, error),
            ));
      }
    } finally {
      _pendingOperations.remove(key);
      if (mounted) setState(() {});
    }
  }

  Future<void> _scanAfterOperation() async {
    if (!mounted) return;
    setState(() {
      _loading = true;
      _loadError = null;
    });
    try {
      final snapshot = await widget.repository.scan();
      if (mounted) {
        setState(() {
          _snapshot = snapshot;
          _loadError = null;
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _loadError = 'The skill action completed, but the list could not '
              'refresh: ${_safeSkillErrorDetail(error)}';
        });
      }
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  bool get _scanBusy => _loading || _pendingOperations.isNotEmpty;

  @override
  Widget build(BuildContext context) {
    final snapshot = _snapshot;
    final skills = _visibleSkills;
    return FocusTraversalGroup(
      child: SingleChildScrollView(
        padding: EdgeInsets.all(
          MediaQuery.sizeOf(context).width < 400 ? 16 : 18,
        ),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 900),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _heading(),
                const SizedBox(height: 14),
                if (snapshot != null) _sourceStatus(snapshot),
                if (_loadError != null) ...[
                  const SizedBox(height: 12),
                  SkillsStoreNotice(
                    icon: Icons.error_outline,
                    title: 'Skill list could not be refreshed',
                    message: snapshot == null
                        ? _loadError!
                        : 'The last successful list is still shown. $_loadError',
                    color: AppColors.danger,
                    action: TextButton.icon(
                      onPressed: _scanBusy ? null : _scan,
                      icon: const Icon(Icons.refresh, size: 17),
                      label: const Text('Retry scan'),
                    ),
                  ),
                ],
                const SizedBox(height: 14),
                _filterBar(snapshot),
                const SizedBox(height: 10),
                if (_loading && snapshot == null)
                  const SkillsStoreLoadingCard()
                else if (snapshot == null && _loadError == null)
                  const SkillsStoreLoadingCard()
                else if (snapshot != null && skills.isEmpty)
                  _emptyState(snapshot)
                else if (snapshot != null)
                  _skillList(skills),
                if (_operationErrors.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  ..._operationErrors.entries.map((entry) => Padding(
                        padding: const EdgeInsets.only(bottom: 8),
                        child: SkillsStoreNotice(
                          icon: Icons.error_outline,
                          title: 'Skill action needs attention',
                          message: entry.value.error,
                          color: AppColors.danger,
                          action: TextButton.icon(
                            onPressed: _loading ||
                                    _pendingOperations.contains(entry.key)
                                ? null
                                : () => _runOperation(
                                      entry.value.skill,
                                      entry.value.operation,
                                    ),
                            icon: const Icon(Icons.refresh, size: 16),
                            label: const Text('Retry action'),
                          ),
                        ),
                      )),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _heading() => Row(
        children: [
          Container(
            width: 40,
            height: 40,
            decoration: BoxDecoration(
              color: AppColors.toolAccent.withValues(alpha: 0.13),
              borderRadius: BorderRadius.circular(12),
              border: Border.all(
                  color: AppColors.toolAccent.withValues(alpha: 0.3)),
            ),
            child: const Icon(Icons.extension_outlined,
                color: AppColors.toolAccent),
          ),
          const SizedBox(width: 12),
          const Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('Skill storage', style: AppTypography.titleLarge),
                SizedBox(height: 3),
                Text('Review discovered skills and their requested access.',
                    style: AppTypography.bodySmall),
              ],
            ),
          ),
          IconButton(
            tooltip: _loading ? 'Refreshing skill list' : 'Refresh skill list',
            onPressed: _scanBusy ? null : _scan,
            icon: _loading
                ? const SizedBox(
                    width: 16,
                    height: 16,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  )
                : const Icon(Icons.refresh),
          ),
        ],
      );

  Widget _sourceStatus(SkillCatalogSnapshotModel snapshot) {
    final unavailable = snapshot.sources
        .where((source) =>
            source.phase == SkillSourcePhase.unavailable ||
            source.phase == SkillSourcePhase.unknown)
        .toList(growable: false);
    final partial = snapshot.sources
        .where((source) => source.phase == SkillSourcePhase.partial)
        .toList(growable: false);
    if (unavailable.isEmpty && partial.isEmpty) return const SizedBox.shrink();
    final isUnavailable = unavailable.isNotEmpty;
    final affected = [...unavailable, ...partial];
    return SkillsStoreNotice(
      icon: isUnavailable ? Icons.folder_off_outlined : Icons.info_outline,
      title: isUnavailable
          ? 'Some skill folders are unavailable'
          : 'Some skills could not be read',
      message: affected
          .map((source) =>
              '${source.displayName}: ${_sourceErrorMessage(source)}')
          .join('\n'),
      color: isUnavailable ? AppColors.warning : AppColors.primary,
      action: TextButton.icon(
        onPressed: _scanBusy ? null : _scan,
        icon: const Icon(Icons.refresh, size: 17),
        label: const Text('Retry scan'),
      ),
    );
  }

  Widget _filterBar(SkillCatalogSnapshotModel? snapshot) {
    final installed =
        snapshot?.skills.where((skill) => skill.isInstalled).length ?? 0;
    final available =
        snapshot?.skills.where((skill) => !skill.isInstalled).length ?? 0;
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        _filterChip(_SkillFilter.all, 'All', snapshot?.skills.length ?? 0),
        _filterChip(_SkillFilter.installed, 'Installed', installed),
        _filterChip(_SkillFilter.available, 'Available', available),
      ],
    );
  }

  Widget _filterChip(_SkillFilter filter, String label, int count) =>
      FilterChip(
        selected: _filter == filter,
        label: Text('$label  $count'),
        onSelected: (_) => setState(() => _filter = filter),
        selectedColor: AppColors.primaryGlow,
        checkmarkColor: AppColors.primary,
        side: BorderSide(
          color: _filter == filter
              ? AppColors.primary.withValues(alpha: 0.45)
              : AppColors.border,
        ),
        labelStyle: AppTypography.bodySmall.copyWith(
          color:
              _filter == filter ? AppColors.primary : AppColors.textSecondary,
        ),
      );

  Widget _emptyState(SkillCatalogSnapshotModel snapshot) {
    final rootsUnavailable = snapshot.sources.any((source) =>
        source.phase == SkillSourcePhase.unavailable ||
        source.phase == SkillSourcePhase.unknown);
    if (rootsUnavailable) {
      return SkillsStoreNotice(
        icon: Icons.folder_off_outlined,
        title: 'No skills could be loaded',
        message:
            'Retry the scan after making the unavailable skill folder readable.',
        color: AppColors.warning,
        action: TextButton.icon(
          onPressed: _scanBusy ? null : _scan,
          icon: const Icon(Icons.refresh, size: 17),
          label: const Text('Retry scan'),
        ),
      );
    }
    final filterName = switch (_filter) {
      _SkillFilter.all => snapshot.sources
              .any((source) => source.phase == SkillSourcePhase.partial)
          ? 'No readable skills were found because some entries could not be scanned.'
          : snapshot.sources
                  .any((source) => source.phase == SkillSourcePhase.available)
              ? 'No skills were found in the available skill folders.'
              : 'No skill folders have been created yet. Add a skill to app-managed storage, then rescan.',
      _SkillFilter.installed => 'No installed skills were found.',
      _SkillFilter.available => 'No installable skills were found.',
    };
    return SkillsStoreNotice(
      icon: Icons.extension_off_outlined,
      title: 'Skill list is empty',
      message: filterName,
      color: AppColors.textMuted,
      action: TextButton(
        onPressed: _scanBusy ? null : _scan,
        child: const Text('Rescan folders'),
      ),
    );
  }

  Widget _skillList(List<SkillManifest> skills) => ConstrainedBox(
        constraints: const BoxConstraints(maxHeight: 390),
        child: Scrollbar(
          child: ListView.separated(
            shrinkWrap: true,
            itemCount: skills.length,
            separatorBuilder: (_, __) => const SizedBox(height: 8),
            itemBuilder: (context, index) => _buildSkillCard(skills[index]),
          ),
        ),
      );

  Widget _buildSkillCard(SkillManifest skill) {
    final operationKey = 'install:${skill.installPath ?? skill.name}';
    final removeKey = 'remove:${skill.installPath ?? skill.name}';
    final busy = _pendingOperations.contains(operationKey) ||
        _pendingOperations.contains(removeKey) ||
        _openingInspections.contains(skill.installPath ?? skill.name);
    return SkillsStoreSkillCard(
      skill: skill,
      busy: busy,
      onInspect: () => _inspect(skill),
    );
  }

  String _sourceDescription(SkillSourcePhase phase) => switch (phase) {
        SkillSourcePhase.missing => 'folder not present',
        SkillSourcePhase.available => 'ready',
        SkillSourcePhase.partial => 'some entries were skipped',
        SkillSourcePhase.unavailable => 'folder could not be read',
        SkillSourcePhase.unknown => 'status is unknown',
      };

  String _sourceErrorMessage(SkillSourceStatusModel source) {
    final error = source.error;
    if (error == null || _containsAbsoluteLocalPath(error)) {
      return _sourceDescription(source.phase);
    }
    return error;
  }
}

String _skillOperationError(
  String operation,
  SkillManifest skill,
  Object error,
) {
  final detail = error.toString();
  if (_containsAbsoluteLocalPath(detail)) {
    return 'Could not $operation ${skill.name}. Check that the app-managed skill folder is available, then retry.';
  }
  return 'Could not $operation ${skill.name}: $detail';
}

String _safeSkillErrorDetail(Object error) {
  final detail = error.toString();
  if (_containsAbsoluteLocalPath(detail)) {
    return 'The skill catalog could not be read.';
  }
  return detail;
}

bool _containsAbsoluteLocalPath(String detail) =>
    RegExp(r'[A-Za-z]:[\\/]').hasMatch(detail) ||
    RegExp(r'\\\\[^\\\s]+\\').hasMatch(detail) ||
    RegExp(r'(?<![\w:])/(?:[^/\s]+/)*[^/\s]+').hasMatch(detail);

class _FailedSkillOperation {
  final SkillManifest skill;
  final String operation;
  final String error;

  const _FailedSkillOperation({
    required this.skill,
    required this.operation,
    required this.error,
  });
}
