import 'package:flutter/material.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';
import 'thinking_pulse.dart';

/// Clickable action badge chip with expandable accordion disclosure for internal thoughts & tool telemetry.
class ActionBadgeAccordion extends StatefulWidget {
  final String title;
  final String? thoughtStream;
  final Map<String, dynamic>? toolArguments;
  final String? toolOutput;
  final bool isRunning;
  final bool outputFailed;
  final Color badgeColor;
  final IconData? icon;

  const ActionBadgeAccordion({
    super.key,
    required this.title,
    this.thoughtStream,
    this.toolArguments,
    this.toolOutput,
    this.isRunning = false,
    this.outputFailed = false,
    this.badgeColor = AppColors.warning,
    this.icon,
  });

  @override
  State<ActionBadgeAccordion> createState() => _ActionBadgeAccordionState();
}

class _ActionBadgeAccordionState extends State<ActionBadgeAccordion>
    with SingleTickerProviderStateMixin {
  bool _isExpanded = false;

  @override
  Widget build(BuildContext context) {
    final hasContent = (widget.thoughtStream != null &&
            widget.thoughtStream!.isNotEmpty) ||
        (widget.toolArguments != null && widget.toolArguments!.isNotEmpty) ||
        (widget.toolOutput != null && widget.toolOutput!.isNotEmpty);

    return Container(
      margin: const EdgeInsets.symmetric(vertical: 4),
      decoration: BoxDecoration(
        color: AppColors.surfaceElevated.withValues(alpha: 0.85),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(
          color: _isExpanded
              ? widget.badgeColor.withValues(alpha: 0.5)
              : AppColors.border,
          width: 1,
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          // Header Chip / Tap Target
          InkWell(
            onTap: hasContent
                ? () {
                    setState(() {
                      _isExpanded = !_isExpanded;
                    });
                  }
                : null,
            borderRadius: BorderRadius.circular(10),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (widget.isRunning)
                    Flexible(
                        child: ThinkingPulse(
                            label: widget.title, isThinking: true))
                  else ...[
                    Icon(
                      widget.icon ?? Icons.auto_awesome,
                      size: 14,
                      color: widget.badgeColor,
                    ),
                    const SizedBox(width: 6),
                    Flexible(
                      child: Text(
                        widget.title,
                        overflow: TextOverflow.ellipsis,
                        style: AppTypography.caption.copyWith(
                          color: widget.badgeColor,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ],
                  if (hasContent) ...[
                    const SizedBox(width: 8),
                    Icon(
                      _isExpanded
                          ? Icons.keyboard_arrow_up
                          : Icons.keyboard_arrow_down,
                      size: 14,
                      color: widget.badgeColor.withValues(alpha: 0.8),
                    ),
                  ],
                ],
              ),
            ),
          ),

          // Collapsible Accordion Content
          if (_isExpanded && hasContent)
            Container(
              width: double.infinity,
              padding: const EdgeInsets.all(12),
              decoration: const BoxDecoration(
                border: Border(
                  top: BorderSide(color: AppColors.divider, width: 1),
                ),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  if (widget.thoughtStream != null &&
                      widget.thoughtStream!.isNotEmpty) ...[
                    Row(
                      children: [
                        const Icon(Icons.psychology,
                            size: 13, color: AppColors.textMuted),
                        const SizedBox(width: 6),
                        Text('INTERNAL REASONING',
                            style: AppTypography.monoSmall),
                      ],
                    ),
                    const SizedBox(height: 6),
                    Container(
                      padding: const EdgeInsets.all(8),
                      decoration: BoxDecoration(
                        color: AppColors.background,
                        borderRadius: BorderRadius.circular(6),
                      ),
                      child: Text(
                        widget.thoughtStream!,
                        style: AppTypography.mono.copyWith(
                          color:
                              AppColors.textSecondary.withValues(alpha: 0.85),
                          fontSize: 11.5,
                        ),
                      ),
                    ),
                  ],
                  if (widget.toolArguments != null &&
                      widget.toolArguments!.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    Text('ARGUMENTS', style: AppTypography.monoSmall),
                    const SizedBox(height: 4),
                    Text(
                      widget.toolArguments.toString(),
                      style: AppTypography.monoSmall
                          .copyWith(color: AppColors.primary),
                    ),
                  ],
                  if (widget.toolOutput != null &&
                      widget.toolOutput!.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    Text('OUTPUT', style: AppTypography.monoSmall),
                    const SizedBox(height: 4),
                    Text(
                      widget.toolOutput!,
                      style: AppTypography.monoSmall.copyWith(
                          color: widget.outputFailed
                              ? AppColors.danger
                              : AppColors.success),
                    ),
                  ],
                ],
              ),
            ),
        ],
      ),
    );
  }
}
