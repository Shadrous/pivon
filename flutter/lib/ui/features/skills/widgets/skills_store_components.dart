import 'package:flutter/material.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';

class SkillsStoreSkillCard extends StatelessWidget {
  final SkillManifest skill;
  final bool busy;
  final VoidCallback onInspect;

  const SkillsStoreSkillCard({
    super.key,
    required this.skill,
    required this.busy,
    required this.onInspect,
  });

  @override
  Widget build(BuildContext context) {
    final riskColor = switch (skill.riskLevel.toLowerCase()) {
      'high' => AppColors.danger,
      'low' => AppColors.success,
      _ => AppColors.warning,
    };
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: AppColors.border),
      ),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final details = Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(skill.displayName ?? skill.name,
                      style: AppTypography.titleMedium),
                  _tag(
                    skill.isInstalled ? 'Installed' : 'Available',
                    skill.isInstalled ? AppColors.success : AppColors.primary,
                  ),
                  _tag('${skill.riskLevel} risk', riskColor),
                ],
              ),
              const SizedBox(height: 6),
              Text(skill.description, style: AppTypography.bodyRegular),
              const SizedBox(height: 5),
              Text(
                '${skill.author ?? 'Unknown author'} · v${skill.version} · ${skill.provenanceStatus}',
                style: AppTypography.caption,
              ),
              if (!skill.verified) ...[
                const SizedBox(height: 4),
                Text('Source has not been independently verified.',
                    style: AppTypography.caption
                        .copyWith(color: AppColors.warning)),
              ],
            ],
          );
          final action = busy
              ? const SizedBox(
                  width: 20,
                  height: 20,
                  child: CircularProgressIndicator(strokeWidth: 2),
                )
              : OutlinedButton.icon(
                  onPressed: onInspect,
                  icon: const Icon(Icons.security_outlined, size: 17),
                  label: const Text('Inspect'),
                );
          if (constraints.maxWidth < 560) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                details,
                const SizedBox(height: 10),
                Align(alignment: Alignment.centerRight, child: action),
              ],
            );
          }
          return Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(child: details),
              const SizedBox(width: 14),
              action,
            ],
          );
        },
      ),
    );
  }

  Widget _tag(String label, Color color) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 3),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.11),
          borderRadius: BorderRadius.circular(6),
          border: Border.all(color: color.withValues(alpha: 0.32)),
        ),
        child: Text(label, style: AppTypography.caption.copyWith(color: color)),
      );
}

class SkillsStoreNotice extends StatelessWidget {
  final IconData icon;
  final String title;
  final String message;
  final Color color;
  final Widget? action;

  const SkillsStoreNotice({
    super.key,
    required this.icon,
    required this.title,
    required this.message,
    required this.color,
    this.action,
  });

  @override
  Widget build(BuildContext context) => Container(
        padding: const EdgeInsets.all(13),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.07),
          borderRadius: BorderRadius.circular(11),
          border: Border.all(color: color.withValues(alpha: 0.25)),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(icon, color: color, size: 19),
            const SizedBox(width: 9),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title,
                      style: AppTypography.bodyRegular.copyWith(color: color)),
                  const SizedBox(height: 4),
                  SelectableText(message, style: AppTypography.bodySmall),
                  if (action != null)
                    Align(alignment: Alignment.centerRight, child: action!),
                ],
              ),
            ),
          ],
        ),
      );
}

class SkillsStoreLoadingCard extends StatelessWidget {
  const SkillsStoreLoadingCard({super.key});

  @override
  Widget build(BuildContext context) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 22),
        decoration: BoxDecoration(
          color: AppColors.surface,
          borderRadius: BorderRadius.circular(12),
          border: Border.all(color: AppColors.border),
        ),
        child: const Row(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            SizedBox(
              width: 17,
              height: 17,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
            SizedBox(width: 10),
            Text('Reading skill folders…', style: AppTypography.bodySmall),
          ],
        ),
      );
}
