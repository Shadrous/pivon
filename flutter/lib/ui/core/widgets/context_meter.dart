import 'package:flutter/material.dart';
import 'package:piertanova/data/models/session_model.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';

/// Visual Context Budget Meter showing dynamic proportional partitioning.
class ContextMeter extends StatelessWidget {
  final ContextStats stats;
  final bool isCompact;

  const ContextMeter({
    super.key,
    required this.stats,
    this.isCompact = false,
  });

  @override
  Widget build(BuildContext context) {
    final total = stats.totalContext;
    final systemTokens = stats.systemTokens;
    final toolSchemaTokens = stats.toolSchemaTokens;
    final skillsTokens = stats.skillsTokens;
    final summaryTokens = stats.summaryTokens;
    final injectedTokens = stats.injectedTokens;
    final convoTokens = stats.convoTokens;
    final used = stats.assembledTokens > 0
        ? stats.assembledTokens
        : (systemTokens +
            skillsTokens +
            summaryTokens +
            injectedTokens +
            convoTokens +
            toolSchemaTokens);
    final usedRatio = total > 0 ? (used / total).clamp(0.0, 1.0) : 0.0;
    final freeTokens = total > 0 ? (total - used).clamp(0, total) : 0;
    final totalLabel = total > 0 ? '${total ~/ 1024}K' : 'unavailable';
    // Rust's request accounting estimates token usage; the model's tokenizer
    // may produce a different count. The total is the configured context limit.
    // Flutter flex values must be positive, so an empty segment uses one layout
    // unit without displaying that layout value as token usage.
    final systemFlex = systemTokens > 0 ? systemTokens : 1;

    return Container(
      padding: EdgeInsets.all(isCompact ? 8 : 12),
      decoration: BoxDecoration(
        color: AppColors.surfaceElevated,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: AppColors.border, width: 1),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          // Header Row
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              Flexible(
                child: FittedBox(
                  fit: BoxFit.scaleDown,
                  alignment: Alignment.centerLeft,
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      const Icon(Icons.memory,
                          size: 14, color: AppColors.primary),
                      const SizedBox(width: 6),
                      Text('CONTEXT BUDGET', style: AppTypography.caption),
                      if (stats.isSummarizing) ...[
                        const SizedBox(width: 8),
                        Container(
                          width: 6,
                          height: 6,
                          decoration: const BoxDecoration(
                            color: AppColors.warning,
                            shape: BoxShape.circle,
                          ),
                        ),
                        const SizedBox(width: 4),
                        Text(
                          'Compacting...',
                          style: AppTypography.monoSmall
                              .copyWith(color: AppColors.warning),
                        ),
                      ],
                    ],
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Flexible(
                child: FittedBox(
                  fit: BoxFit.scaleDown,
                  alignment: Alignment.centerRight,
                  child: Tooltip(
                    message:
                        'Usage is estimated by Rust request accounting. The total is the configured context limit.',
                    child: Text(
                      '~$used / $totalLabel tokens (~${(usedRatio * 100).toStringAsFixed(1)}%)',
                      style: AppTypography.monoSmall.copyWith(
                        color: usedRatio > 0.85
                            ? AppColors.danger
                            : AppColors.textSecondary,
                      ),
                    ),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 8),

          // Proportional Multi-Segment Progress Bar
          ClipRRect(
            borderRadius: BorderRadius.circular(4),
            child: Container(
              height: 8,
              width: double.infinity,
              color: AppColors.surfaceHover,
              child: Row(
                children: [
                  // System Prompt Segment
                  Flexible(
                    flex: systemFlex,
                    child:
                        Container(color: const Color(0xFF64B5F6)), // Light Blue
                  ),
                  // Summary Segment
                  if (toolSchemaTokens > 0)
                    Flexible(
                      flex: toolSchemaTokens,
                      child: Container(color: const Color(0xFF90CAF9)),
                    ),
                  if (skillsTokens > 0)
                    Flexible(
                      flex: skillsTokens,
                      child: Container(color: const Color(0xFFFFB74D)),
                    ),
                  if (summaryTokens > 0)
                    Flexible(
                      flex: summaryTokens,
                      child:
                          Container(color: const Color(0xFFBA68C8)), // Purple
                    ),
                  // Injected Memory Segment
                  if (injectedTokens > 0)
                    Flexible(
                      flex: injectedTokens,
                      child: Container(color: const Color(0xFF4DB6AC)), // Teal
                    ),
                  // Active Conversation Window Segment
                  if (convoTokens > 0)
                    Flexible(
                      flex: convoTokens,
                      child: Container(color: AppColors.primary),
                    ),
                  // Free Headroom Segment
                  Flexible(
                    flex: freeTokens > 0 ? freeTokens : 1,
                    child: Container(color: Colors.transparent),
                  ),
                ],
              ),
            ),
          ),

          if (!isCompact) ...[
            const SizedBox(height: 8),
            // Legend
            Wrap(
              spacing: 12,
              runSpacing: 4,
              children: [
                _LegendItem(
                    color: const Color(0xFF64B5F6),
                    label: 'System (~$systemTokens)'),
                if (toolSchemaTokens > 0)
                  _LegendItem(
                      color: const Color(0xFF90CAF9),
                      label: 'Tools (~$toolSchemaTokens)'),
                if (skillsTokens > 0)
                  _LegendItem(
                      color: const Color(0xFFFFB74D),
                      label: 'Skills (~$skillsTokens)'),
                if (summaryTokens > 0)
                  _LegendItem(
                      color: const Color(0xFFBA68C8),
                      label: 'Summaries (~$summaryTokens)'),
                if (injectedTokens > 0)
                  _LegendItem(
                      color: const Color(0xFF4DB6AC),
                      label: 'RAG (~$injectedTokens)'),
                _LegendItem(
                    color: AppColors.primary, label: 'Chat (~$convoTokens)'),
                _LegendItem(
                    color: AppColors.border,
                    label: 'Free (~${freeTokens ~/ 1024}K)'),
              ],
            ),
          ],
        ],
      ),
    );
  }
}

class _LegendItem extends StatelessWidget {
  final Color color;
  final String label;

  const _LegendItem({required this.color, required this.label});

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Container(
          width: 8,
          height: 8,
          decoration: BoxDecoration(
              color: color, borderRadius: BorderRadius.circular(2)),
        ),
        const SizedBox(width: 4),
        Text(label, style: AppTypography.monoSmall.copyWith(fontSize: 10)),
      ],
    );
  }
}
