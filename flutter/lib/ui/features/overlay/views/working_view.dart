import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/action_badge_accordion.dart';
import 'package:piertanova/ui/core/widgets/piertanova_logo.dart';
import 'package:piertanova/ui/core/widgets/throttled_markdown_renderer.dart';

/// State 2 — Active Reasoning, Streaming, and Latched Sidebar Companion.
class WorkingView extends StatefulWidget {
  final String activePrompt;
  final String streamingResponse;
  final String thoughtStream;
  final bool isGenerating;
  final bool isThinking;
  final List<Map<String, dynamic>> toolEvents;
  final List<Map<String, dynamic>> messages;
  final PiertanovaConfig config;
  final VoidCallback onStop;
  final VoidCallback onExpandToDocked;
  final VoidCallback onMinimizeToInput;
  final ValueChanged<String>? onFollowUpSubmit;

  const WorkingView({
    super.key,
    required this.activePrompt,
    required this.streamingResponse,
    required this.thoughtStream,
    required this.isGenerating,
    required this.isThinking,
    required this.toolEvents,
    this.messages = const [],
    required this.config,
    required this.onStop,
    required this.onExpandToDocked,
    required this.onMinimizeToInput,
    this.onFollowUpSubmit,
  });

  @override
  State<WorkingView> createState() => _WorkingViewState();
}

class _WorkingViewState extends State<WorkingView> {
  final TextEditingController _followUpController = TextEditingController();
  final ScrollController _scrollController = ScrollController();

  @override
  void dispose() {
    _followUpController.dispose();
    _scrollController.dispose();
    super.dispose();
  }

  void _submitFollowUp() {
    final text = _followUpController.text.trim();
    if (text.isNotEmpty) {
      widget.onFollowUpSubmit?.call(text);
      _followUpController.clear();
    }
  }

  @override
  Widget build(BuildContext context) {
    final isLeft = widget.config.latchPosition == 'left';

    return Stack(
      clipBehavior: Clip.none,
      children: [
        Container(
          width: double.infinity,
          height: double.infinity,
          decoration: BoxDecoration(
            color: AppColors.surface.withValues(alpha: 0.98),
            borderRadius: BorderRadius.circular(12),
            border: Border.all(color: AppColors.border, width: 1.2),
            boxShadow: const [
              BoxShadow(
                color: Color(0x77000000),
                blurRadius: 28,
                offset: Offset(0, 10),
              ),
            ],
          ),
          child: Column(
            children: [
              // Header Bar
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
                decoration: const BoxDecoration(
                  border: Border(bottom: BorderSide(color: AppColors.divider)),
                ),
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [
                    Row(
                      children: [
                        PiertanovaLogo(
                          size: 18,
                          isThinking: widget.isThinking || widget.isGenerating,
                          glowColor: widget.isThinking ? AppColors.warning : AppColors.primary,
                        ),
                        const SizedBox(width: 8),
                        Text(
                          widget.isThinking
                              ? 'Pondering...'
                              : (widget.isGenerating ? 'Generating response...' : 'Piertanova Companion'),
                          style: AppTypography.titleMedium.copyWith(
                            fontSize: 13,
                            color: widget.isThinking ? AppColors.warning : AppColors.textPrimary,
                          ),
                        ),
                      ],
                    ),
                    Row(
                      children: [
                        IconButton(
                          icon: const Icon(Icons.open_in_full, size: 14),
                          tooltip: 'Expand to Workspace',
                          onPressed: widget.onExpandToDocked,
                          color: AppColors.textMuted,
                          padding: EdgeInsets.zero,
                          constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                        ),
                        IconButton(
                          icon: const Icon(Icons.close, size: 15),
                          tooltip: 'Close to Bar',
                          onPressed: widget.onMinimizeToInput,
                          color: AppColors.textMuted,
                          padding: EdgeInsets.zero,
                          constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                        ),
                      ],
                    ),
                  ],
                ),
              ),

              // Scrollable Conversation Area
              Expanded(
                child: SingleChildScrollView(
                  controller: _scrollController,
                  padding: const EdgeInsets.all(14),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      // Past messages
                      for (final msg in widget.messages) ...[
                        if (msg['role'] == 'user')
                          Container(
                            margin: const EdgeInsets.only(bottom: 8),
                            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                            decoration: BoxDecoration(
                              color: AppColors.surfaceElevated,
                              borderRadius: BorderRadius.circular(8),
                              border: Border.all(color: AppColors.border),
                            ),
                            child: Row(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                const Icon(Icons.person, size: 14, color: AppColors.primary),
                                const SizedBox(width: 8),
                                Expanded(child: Text(msg['content'] ?? '', style: AppTypography.bodyRegular.copyWith(fontSize: 12))),
                              ],
                            ),
                          )
                        else
                          Padding(
                            padding: const EdgeInsets.only(bottom: 12),
                            child: ThrottledMarkdownRenderer(
                              rawContent: msg['content'] ?? '',
                              isStreaming: false,
                            ),
                          ),
                      ],

                      // Active User Prompt Bubble
                      if (widget.activePrompt.isNotEmpty) ...[
                        Container(
                          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                          decoration: BoxDecoration(
                            color: AppColors.surfaceElevated,
                            borderRadius: BorderRadius.circular(8),
                            border: Border.all(color: AppColors.border),
                          ),
                          child: Row(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              const Icon(Icons.person, size: 14, color: AppColors.primary),
                              const SizedBox(width: 8),
                              Expanded(
                                child: Text(
                                  widget.activePrompt,
                                  style: AppTypography.bodyRegular.copyWith(fontSize: 12, fontWeight: FontWeight.w500),
                                ),
                              ),
                            ],
                          ),
                        ),
                        const SizedBox(height: 10),
                      ],

                      // Collapsible Thinking Accordion Badge
                      if (widget.thoughtStream.isNotEmpty || widget.isThinking)
                        ActionBadgeAccordion(
                          title: widget.isThinking ? 'Pondering & Planning...' : 'Thought Process (Completed)',
                          thoughtStream: widget.thoughtStream,
                          isRunning: widget.isThinking,
                          badgeColor: AppColors.warning,
                          icon: Icons.psychology,
                        ),

                      // Tool Event Badges
                      for (final evt in widget.toolEvents)
                        ActionBadgeAccordion(
                          title: 'Tool: ${evt['tool_name'] ?? 'Operation'}',
                          toolArguments: evt['arguments'] as Map<String, dynamic>?,
                          toolOutput: evt['output'] as String?,
                          isRunning: evt['output'] == null,
                          badgeColor: AppColors.toolAccent,
                          icon: Icons.build_circle_outlined,
                        ),

                      if (widget.activePrompt.isNotEmpty || widget.streamingResponse.isNotEmpty)
                        const SizedBox(height: 10),

                      // Streaming Response Text
                      if (widget.streamingResponse.isNotEmpty || widget.isGenerating)
                        ThrottledMarkdownRenderer(
                          rawContent: widget.streamingResponse.isNotEmpty
                              ? widget.streamingResponse
                              : (widget.isGenerating ? 'Thinking...' : ''),
                          isStreaming: widget.isGenerating,
                          onStop: widget.onStop,
                        ),
                    ],
                  ),
                ),
              ),

              // Bottom Follow-up Input Bar
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                decoration: const BoxDecoration(
                  color: AppColors.surfaceElevated,
                  border: Border(top: BorderSide(color: AppColors.divider)),
                ),
                child: Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _followUpController,
                        style: AppTypography.bodyRegular.copyWith(fontSize: 12),
                        decoration: const InputDecoration(
                          hintText: 'Type follow-up... (Enter to send)',
                          isDense: true,
                          contentPadding: EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                          border: InputBorder.none,
                          enabledBorder: InputBorder.none,
                          focusedBorder: InputBorder.none,
                          filled: false,
                        ),
                        onSubmitted: (_) => _submitFollowUp(),
                      ),
                    ),
                    IconButton(
                      icon: const Icon(Icons.arrow_upward_rounded, size: 16),
                      onPressed: _submitFollowUp,
                      style: IconButton.styleFrom(
                        backgroundColor: AppColors.primary,
                        foregroundColor: Colors.white,
                        minimumSize: const Size(28, 28),
                        padding: EdgeInsets.zero,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),

        // Center Edge Arrow Toggle Button (Integrated Inside Window Bounds)
        Positioned(
          left: isLeft ? null : 6,
          right: isLeft ? 6 : null,
          top: 0,
          bottom: 0,
          child: Center(
            child: Tooltip(
              message: 'Expand to Workspace',
              child: InkWell(
                onTap: widget.onExpandToDocked,
                borderRadius: BorderRadius.circular(12),
                child: Container(
                  width: 22,
                  height: 46,
                  decoration: BoxDecoration(
                    color: AppColors.surfaceElevated.withValues(alpha: 0.95),
                    borderRadius: BorderRadius.circular(11),
                    border: Border.all(color: AppColors.primary.withValues(alpha: 0.6), width: 1.2),
                    boxShadow: const [
                      BoxShadow(color: Color(0x88000000), blurRadius: 10, offset: Offset(0, 2)),
                    ],
                  ),
                  child: Icon(
                    isLeft ? Icons.chevron_right : Icons.chevron_left,
                    size: 16,
                    color: AppColors.primary,
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}
