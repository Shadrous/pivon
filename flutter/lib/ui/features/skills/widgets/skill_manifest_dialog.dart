import 'package:flutter/material.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';

/// Security inspection preview dialog prior to 1-click installing a community/local skill.
class SkillManifestDialog extends StatelessWidget {
  final SkillManifest skill;
  final VoidCallback onInstall;
  final VoidCallback? onRemove;

  const SkillManifestDialog({
    super.key,
    required this.skill,
    required this.onInstall,
    this.onRemove,
  });

  @override
  Widget build(BuildContext context) {
    final isTrusted = skill.verified && skill.provenanceStatus == 'trusted';
    final isHighRisk = skill.isDangerous;
    final isUnknownRisk = skill.riskLevel == 'unknown';
    final riskColor = isHighRisk
        ? AppColors.danger
        : (isUnknownRisk || !isTrusted ? AppColors.warning : AppColors.success);
    final sourceLabel = _sourceLabel(skill.source);

    return Dialog(
      backgroundColor: AppColors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(
          color: isHighRisk
              ? AppColors.danger.withValues(alpha: 0.6)
              : AppColors.border,
          width: 1.2,
        ),
      ),
      child: Container(
        width: 520,
        padding: const EdgeInsets.all(20),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            // Header
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Row(
                  children: [
                    Icon(
                      isHighRisk
                          ? Icons.warning_amber_rounded
                          : Icons.verified_user_outlined,
                      color: isHighRisk ? AppColors.danger : riskColor,
                      size: 22,
                    ),
                    const SizedBox(width: 10),
                    Text(
                      skill.name,
                      style: AppTypography.titleLarge,
                    ),
                  ],
                ),
                Container(
                  padding:
                      const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                  decoration: BoxDecoration(
                    color: isHighRisk
                        ? AppColors.danger.withValues(alpha: 0.15)
                        : riskColor.withValues(alpha: 0.15),
                    borderRadius: BorderRadius.circular(6),
                  ),
                  child: Text(
                    'ASSESSED RISK: ${skill.riskLevel.toUpperCase()}',
                    style: AppTypography.monoSmall.copyWith(
                      fontWeight: FontWeight.bold,
                      color: isHighRisk ? AppColors.danger : riskColor,
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 12),

            // Description & Author
            Text(
              skill.description,
              style: AppTypography.bodyRegular,
            ),
            const SizedBox(height: 6),
            Text(
              'Author: ${skill.author ?? "Unknown"} • Version: v${skill.version}',
              style: AppTypography.caption,
            ),
            const SizedBox(height: 4),
            Text(
              'Provenance: ${skill.provenanceStatus}',
              style: AppTypography.caption.copyWith(
                color: isTrusted ? AppColors.success : AppColors.warning,
              ),
            ),
            const SizedBox(height: 4),
            Text('Source: $sourceLabel', style: AppTypography.caption),
            if (skill.contentHash != null) ...[
              const SizedBox(height: 4),
              Text('SHA-256: ${skill.contentHash}',
                  style: AppTypography.monoSmall),
            ],
            const SizedBox(height: 16),
            const Divider(color: AppColors.divider),
            const SizedBox(height: 12),

            // Security Permissions & Tools Inspection
            Text('DECLARED TOOL ACCESS', style: AppTypography.monoSmall),
            const SizedBox(height: 6),
            Wrap(
              spacing: 6,
              runSpacing: 6,
              children: skill.tools.map((tool) {
                final isMutating =
                    tool.contains('exec') || tool.contains('write');
                return Container(
                  padding:
                      const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                  decoration: BoxDecoration(
                    color: isMutating
                        ? AppColors.danger.withValues(alpha: 0.1)
                        : AppColors.surfaceElevated,
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(
                      color: isMutating
                          ? AppColors.danger.withValues(alpha: 0.4)
                          : AppColors.border,
                    ),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(
                        isMutating ? Icons.lock_open : Icons.lock_outline,
                        size: 12,
                        color:
                            isMutating ? AppColors.danger : AppColors.textMuted,
                      ),
                      const SizedBox(width: 4),
                      Text(tool,
                          style: AppTypography.monoSmall.copyWith(
                              color: isMutating
                                  ? AppColors.danger
                                  : AppColors.textSecondary)),
                    ],
                  ),
                );
              }).toList(),
            ),
            const SizedBox(height: 14),

            Text('DECLARED PERMISSIONS', style: AppTypography.monoSmall),
            const SizedBox(height: 6),
            if (skill.permissions.isEmpty)
              Text('Unknown — this skill declares no permission metadata.',
                  style: AppTypography.caption.copyWith(
                    color: AppColors.warning,
                  ))
            else
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: skill.permissions.map((perm) {
                  return Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                    decoration: BoxDecoration(
                      color: AppColors.primaryGlow,
                      borderRadius: BorderRadius.circular(6),
                      border: Border.all(
                          color: AppColors.primary.withValues(alpha: 0.3)),
                    ),
                    child: Text(perm,
                        style: AppTypography.monoSmall
                            .copyWith(color: AppColors.primary)),
                  );
                }).toList(),
              ),
            const SizedBox(height: 16),
            /*
            if (skill.permissions.isNotEmpty) ...[
              Text('REQUIRED PERMISSIONS', style: AppTypography.monoSmall),
              const SizedBox(height: 6),
              Wrap(
                spacing: 6,
                runSpacing: 6,
                children: skill.permissions.map((perm) {
                  return Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                    decoration: BoxDecoration(
                      color: AppColors.primaryGlow,
                      borderRadius: BorderRadius.circular(6),
                      border: Border.all(
                          color: AppColors.primary.withValues(alpha: 0.3)),
                    ),
                    child: Text(perm,
                        style: AppTypography.monoSmall
                            .copyWith(color: AppColors.primary)),
                  );
                }).toList(),
              ),
              const SizedBox(height: 16),
            ],
            */

            // Actions
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              runSpacing: 8,
              children: [
                TextButton(
                  onPressed: () => Navigator.of(context).pop(),
                  child: const Text('Cancel',
                      style: TextStyle(color: AppColors.textMuted)),
                ),
                if (skill.isInstalled && skill.canRemove && onRemove != null)
                  TextButton.icon(
                    onPressed: () {
                      Navigator.of(context).pop();
                      onRemove!();
                    },
                    icon: const Icon(Icons.delete_outline, size: 16),
                    label: const Text('Remove'),
                    style:
                        TextButton.styleFrom(foregroundColor: AppColors.danger),
                  ),
                ElevatedButton.icon(
                  onPressed: skill.isInstalled && !skill.canUpdate
                      ? null
                      : () {
                          Navigator.of(context).pop();
                          onInstall();
                        },
                  icon: const Icon(Icons.download_rounded, size: 16),
                  label: Text(skill.isInstalled
                      ? (skill.canUpdate ? 'Update' : 'Inspect Only')
                      : '1-Click Install'),
                  style: ElevatedButton.styleFrom(
                    backgroundColor:
                        isHighRisk ? AppColors.danger : AppColors.primary,
                    foregroundColor: Colors.white,
                  ),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  String _sourceLabel(Map<String, dynamic>? source) {
    if (source == null) return 'Local file • unverified';
    switch (source['kind']) {
      case 'repository':
        final repository = source['repository'] ?? 'unknown repository';
        final reference = source['reference'];
        return reference == null || reference.toString().isEmpty
            ? 'Repository: $repository (default ref)'
            : 'Repository: $repository @ $reference';
      case 'url':
        return 'URL: ${source['url'] ?? 'unknown'}';
      case 'local':
        return 'Local: ${source['path'] ?? 'unknown'} • unverified';
      default:
        return 'Unknown source • unverified';
    }
  }
}
