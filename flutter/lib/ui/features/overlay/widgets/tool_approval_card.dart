import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:piertanova/data/models/stream_event.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/features/overlay/widgets/tool_presentation.dart';

class ToolApprovalCard extends StatelessWidget {
  final StreamEvent? request;
  final bool isResolving;
  final bool? decision;
  final String? errorMessage;
  final ValueChanged<bool>? onResolve;

  const ToolApprovalCard({
    super.key,
    required this.request,
    required this.isResolving,
    required this.decision,
    required this.errorMessage,
    required this.onResolve,
  });

  @override
  Widget build(BuildContext context) {
    final approval = request;
    if (approval == null) return const SizedBox.shrink();

    final canResolve = approval.requestId?.trim().isNotEmpty == true &&
        !isResolving &&
        decision == null;
    final arguments = approval.arguments;

    final toolLabel = friendlyToolName(approval.toolName);
    return Semantics(
      container: true,
      label: 'Approval required for $toolLabel',
      child: Container(
        width: double.infinity,
        margin: const EdgeInsets.only(bottom: 10),
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: AppColors.warning.withValues(alpha: 0.08),
          borderRadius: BorderRadius.circular(10),
          border: Border.all(color: AppColors.warning.withValues(alpha: 0.45)),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Row(
              children: [
                const Icon(Icons.verified_user_outlined,
                    size: 17, color: AppColors.warning),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    'Approval required: $toolLabel',
                    style: AppTypography.bodySmall.copyWith(
                      color: AppColors.warning,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
              ],
            ),
            if (arguments != null && arguments.isNotEmpty) ...[
              const SizedBox(height: 8),
              SelectableText(
                jsonEncode(arguments),
                style: AppTypography.monoSmall
                    .copyWith(color: AppColors.textSecondary),
              ),
            ],
            if (approval.requestId?.trim().isEmpty ?? true) ...[
              const SizedBox(height: 8),
              Text(
                'The approval request has no usable ID. It cannot be resolved from this view.',
                style: AppTypography.caption.copyWith(color: AppColors.danger),
              ),
            ],
            if (errorMessage != null) ...[
              const SizedBox(height: 8),
              Text(
                'Decision failed: $errorMessage. You can retry.',
                style: AppTypography.caption.copyWith(color: AppColors.danger),
              ),
            ],
            if (decision != null) ...[
              const SizedBox(height: 8),
              Text(
                decision!
                    ? 'Approved. Waiting for the tool result.'
                    : 'Denied. Waiting for the assistant to continue.',
                style: AppTypography.caption.copyWith(
                  color:
                      decision! ? AppColors.success : AppColors.textSecondary,
                ),
              ),
            ] else ...[
              const SizedBox(height: 10),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  OutlinedButton.icon(
                    onPressed: canResolve ? () => onResolve?.call(false) : null,
                    icon: const Icon(Icons.block_outlined, size: 16),
                    label: const Text('Deny'),
                  ),
                  FilledButton.icon(
                    onPressed: canResolve ? () => onResolve?.call(true) : null,
                    icon: isResolving
                        ? const SizedBox(
                            width: 14,
                            height: 14,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.check, size: 16),
                    label: Text(isResolving ? 'Sending decision…' : 'Approve'),
                  ),
                ],
              ),
            ],
          ],
        ),
      ),
    );
  }
}
