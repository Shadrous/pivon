import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/action_badge_accordion.dart';
import 'package:piertanova/ui/core/widgets/piertanova_logo.dart';
import 'package:piertanova/ui/core/widgets/throttled_markdown_renderer.dart';

/// State 2 — Active Reasoning and Streaming Card Overlay.
class WorkingView extends StatelessWidget {
  final String activePrompt;
  final String streamingResponse;
  final String thoughtStream;
  final bool isGenerating;
  final bool isThinking;
  final List<Map<String, dynamic>> toolEvents;
  final PiertanovaConfig config;
  final VoidCallback onStop;
  final VoidCallback onExpandToDocked;
  final VoidCallback onMinimizeToInput;

  const WorkingView({
    super.key,
    required this.activePrompt,
    required this.streamingResponse,
    required this.thoughtStream,
    required this.isGenerating,
    required this.isThinking,
    required this.toolEvents,
    required this.config,
    required this.onStop,
    required this.onExpandToDocked,
    required this.onMinimizeToInput,
  });

  @override
  Widget build(BuildContext context) {
    return Container(
      width: 820,
      height: 520,
      decoration: BoxDecoration(
        color: AppColors.surface.withOpacity(0.97),
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: AppColors.border, width: 1.2),
        boxShadow: const [
          BoxShadow(
            color: Color(0x77000000),
            blurRadius: 32,
            offset: Offset(0, 12),
          ),
        ],
      ),
      child: Column(
        children: [
          // Header Bar
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
            decoration: const BoxDecoration(
              border: Border(bottom: BorderSide(color: AppColors.divider)),
            ),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Row(
                  children: [
                    PiertanovaLogo(
                      size: 20,
                      isThinking: isThinking || isGenerating,
                      glowColor: isThinking ? AppColors.warning : AppColors.primary,
                    ),
                    const SizedBox(width: 10),
                    Text(
                      isThinking
                          ? 'Pondering...'
                          : (isGenerating ? 'Generating response...' : 'Completed'),
                      style: AppTypography.titleMedium.copyWith(
                        fontSize: 14,
                        color: isThinking ? AppColors.warning : AppColors.textPrimary,
                      ),
                    ),
                  ],
                ),
                Row(
                  children: [
                    IconButton(
                      icon: const Icon(Icons.open_in_full, size: 14),
                      tooltip: 'Expand to Workspace',
                      onPressed: onExpandToDocked,
                      color: AppColors.textMuted,
                    ),
                    IconButton(
                      icon: const Icon(Icons.close, size: 16),
                      tooltip: 'Minimize Overlay',
                      onPressed: onMinimizeToInput,
                      color: AppColors.textMuted,
                    ),
                  ],
                ),
              ],
            ),
          ),

          // Scrollable Content
          Expanded(
            child: SingleChildScrollView(
              padding: const EdgeInsets.all(16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  // User Prompt Bubble
                  Container(
                    padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
                    decoration: BoxDecoration(
                      color: AppColors.surfaceElevated,
                      borderRadius: BorderRadius.circular(10),
                      border: Border.all(color: AppColors.border),
                    ),
                    child: Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        const Icon(Icons.person, size: 16, color: AppColors.primary),
                        const SizedBox(width: 10),
                        Expanded(
                          child: Text(
                            activePrompt.isNotEmpty ? activePrompt : 'Analyzing workspace context...',
                            style: AppTypography.bodyRegular.copyWith(fontWeight: FontWeight.w500),
                          ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(height: 12),

                  // Collapsible Thinking Accordion Badge
                  if (thoughtStream.isNotEmpty || isThinking)
                    ActionBadgeAccordion(
                      title: isThinking ? 'Pondering & Planning...' : 'Thought Process (Completed)',
                      thoughtStream: thoughtStream,
                      isRunning: isThinking,
                      badgeColor: AppColors.warning,
                      icon: Icons.psychology,
                    ),

                  // Tool Event Badges
                  for (final evt in toolEvents)
                    ActionBadgeAccordion(
                      title: 'Tool: ${evt['tool_name'] ?? 'Operation'}',
                      toolArguments: evt['arguments'] as Map<String, dynamic>?,
                      toolOutput: evt['output'] as String?,
                      isRunning: evt['output'] == null,
                      badgeColor: AppColors.toolAccent,
                      icon: Icons.build_circle_outlined,
                    ),

                  const SizedBox(height: 12),

                  // Streaming Response Text (100ms Throttled Markdown)
                  ThrottledMarkdownRenderer(
                    rawContent: streamingResponse.isNotEmpty
                        ? streamingResponse
                        : (isGenerating ? 'Thinking...' : ''),
                    isStreaming: isGenerating,
                    onStop: onStop,
                  ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}
