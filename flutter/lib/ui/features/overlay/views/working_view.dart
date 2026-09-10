import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/action_badge_accordion.dart';
import 'package:piertanova/ui/core/widgets/thought_process_button.dart';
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
  final VoidCallback? onMinimizeToInput;
  final bool Function(String)? onFollowUpSubmit;

  final ValueChanged<PiertanovaConfig>? onConfigChanged;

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
    this.onConfigChanged,
    required this.onStop,
    required this.onExpandToDocked,
    this.onMinimizeToInput,
    this.onFollowUpSubmit,
  });

  @override
  State<WorkingView> createState() => _WorkingViewState();
}

class _WorkingViewState extends State<WorkingView> {
  final TextEditingController _followUpController = TextEditingController();
  final FocusNode _followUpFocusNode = FocusNode();
  final ScrollController _scrollController = ScrollController();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _followUpFocusNode.requestFocus();
      }
    });
  }

  @override
  void didUpdateWidget(covariant WorkingView oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Desktop ergonomics: Automatically refocus the text field when streaming concludes
    if (oldWidget.isGenerating && !widget.isGenerating) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          _followUpFocusNode.requestFocus();
        }
      });
    }
  }

  @override
  void dispose() {
    _followUpController.dispose();
    _followUpFocusNode.dispose();
    _scrollController.dispose();
    super.dispose();
  }

  void _submitFollowUp() {
    final text = _followUpController.text.trim();
    if (text.isNotEmpty) {
      final accepted = widget.onFollowUpSubmit?.call(text) ?? false;
      if (accepted) {
        _followUpController.clear();
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) {
            _followUpFocusNode.requestFocus();
          }
        });
      }
    }
  }

  String _getActiveActionLabel() {
    final activeTool = widget.toolEvents.firstWhere(
      (t) => t['output'] == null,
      orElse: () => const {},
    );
    if (activeTool.isNotEmpty) {
      final name = activeTool['tool_name'] as String? ?? 'tool';
      if (name == 'web_search') {
        final q = activeTool['arguments']?['query'] as String?;
        return q != null && q.isNotEmpty
            ? 'Searching web for "$q"...'
            : 'Searching the web...';
      } else if (name == 'read_skills') {
        final sn = activeTool['arguments']?['skill_name'] as String?;
        return sn != null
            ? 'Reading skill "$sn"...'
            : 'Discovering agent skills...';
      } else if (name == 'find_skills') {
        return 'Searching agent skills catalog...';
      } else if (name == 'deep_search') {
        return 'Conducting deep multi-source research...';
      } else if (name == 'get_current_time') {
        return 'Checking system clock...';
      }
      return 'Executing $name...';
    }
    if (widget.isThinking) return 'Reasoning & planning...';
    if (widget.isGenerating) return 'Generating response...';
    return 'Working...';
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
              // Scrollable Conversation Area
              Expanded(
                child: SingleChildScrollView(
                  controller: _scrollController,
                  padding: EdgeInsets.only(
                    top: 14,
                    bottom: 14,
                    left: isLeft ? 14 : 32,
                    right: isLeft ? 32 : 14,
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      // Past messages
                      for (final msg in widget.messages) ...[
                        if (msg['role'] == 'user')
                          Container(
                            margin: const EdgeInsets.only(bottom: 8),
                            padding: const EdgeInsets.symmetric(
                                horizontal: 12, vertical: 8),
                            decoration: BoxDecoration(
                              color: AppColors.surfaceElevated,
                              borderRadius: BorderRadius.circular(8),
                              border: Border.all(color: AppColors.border),
                            ),
                            child: Row(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                const Icon(Icons.person,
                                    size: 14, color: AppColors.primary),
                                const SizedBox(width: 8),
                                Expanded(
                                    child: Text(msg['content'] ?? '',
                                        style: AppTypography.bodyRegular
                                            .copyWith(fontSize: 12))),
                              ],
                            ),
                          )
                        else ...[
                          if (msg.containsKey('thought') &&
                              (msg['thought'] as String).isNotEmpty)
                            ThoughtProcessButton(
                              thought: msg['thought'] as String,
                              initialExpanded: false,
                            ),
                          Padding(
                            padding: const EdgeInsets.only(bottom: 12),
                            child: ThrottledMarkdownRenderer(
                              rawContent: msg['content'] ?? '',
                              isStreaming: false,
                            ),
                          ),
                        ],
                      ],

                      // Active User Prompt Bubble with smooth animated reveal
                      if (widget.activePrompt.isNotEmpty) ...[
                        TweenAnimationBuilder<double>(
                          tween: Tween<double>(begin: 0.0, end: 1.0),
                          duration: const Duration(milliseconds: 250),
                          curve: Curves.easeOutCubic,
                          builder: (context, val, child) {
                            return Opacity(
                              opacity: val,
                              child: Transform.translate(
                                offset: Offset(0, 8 * (1 - val)),
                                child: child,
                              ),
                            );
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                                horizontal: 12, vertical: 8),
                            decoration: BoxDecoration(
                              color: AppColors.surfaceElevated,
                              borderRadius: BorderRadius.circular(8),
                              border: Border.all(color: AppColors.border),
                            ),
                            child: Row(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                const Icon(Icons.person,
                                    size: 14, color: AppColors.primary),
                                const SizedBox(width: 8),
                                Expanded(
                                  child: Text(
                                    widget.activePrompt,
                                    style: AppTypography.bodyRegular.copyWith(
                                        fontSize: 12,
                                        fontWeight: FontWeight.w500),
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                        const SizedBox(height: 10),
                      ],

                      // Active Turn Thought Process Button
                      if (widget.thoughtStream.isNotEmpty || widget.isThinking)
                        ThoughtProcessButton(
                          thought: widget.thoughtStream,
                          isThinking: widget.isThinking,
                        ),

                      // Tool Event Badges
                      for (final evt in widget.toolEvents)
                        ActionBadgeAccordion(
                          title: 'Tool: ${evt['tool_name'] ?? 'Operation'}',
                          toolArguments:
                              evt['arguments'] as Map<String, dynamic>?,
                          toolOutput: evt['output'] as String?,
                          isRunning: evt['output'] == null,
                          badgeColor: AppColors.toolAccent,
                          icon: Icons.build_circle_outlined,
                        ),

                      if (widget.activePrompt.isNotEmpty ||
                          widget.streamingResponse.isNotEmpty)
                        const SizedBox(height: 10),

                      // Streaming Response Text
                      if (widget.streamingResponse.isNotEmpty ||
                          widget.isGenerating)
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
                padding:
                    const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                decoration: const BoxDecoration(
                  color: AppColors.surfaceElevated,
                  border: Border(top: BorderSide(color: AppColors.divider)),
                ),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (widget.onConfigChanged != null) ...[
                      Padding(
                        padding: const EdgeInsets.only(bottom: 6),
                        child: Row(
                          children: [
                            // Thinking Toggle
                            InkWell(
                              onTap: () {
                                widget.onConfigChanged!(
                                  widget.config.copyWith(
                                    disableThinking:
                                        !widget.config.disableThinking,
                                  ),
                                );
                              },
                              borderRadius: BorderRadius.circular(4),
                              child: Container(
                                padding: const EdgeInsets.symmetric(
                                    horizontal: 6, vertical: 3),
                                decoration: BoxDecoration(
                                  color: !widget.config.disableThinking
                                      ? AppColors.warning
                                          .withValues(alpha: 0.15)
                                      : AppColors.surfaceHover,
                                  borderRadius: BorderRadius.circular(4),
                                  border: Border.all(
                                    color: !widget.config.disableThinking
                                        ? AppColors.warning
                                            .withValues(alpha: 0.4)
                                        : AppColors.border,
                                  ),
                                ),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Icon(
                                      Icons.psychology,
                                      size: 11,
                                      color: !widget.config.disableThinking
                                          ? AppColors.warning
                                          : AppColors.textMuted,
                                    ),
                                    const SizedBox(width: 4),
                                    Text(
                                      !widget.config.disableThinking
                                          ? 'Thinking: ON'
                                          : 'Thinking: OFF',
                                      style: AppTypography.monoSmall.copyWith(
                                        fontSize: 9.5,
                                        color: !widget.config.disableThinking
                                            ? AppColors.warning
                                            : AppColors.textMuted,
                                        fontWeight:
                                            !widget.config.disableThinking
                                                ? FontWeight.w600
                                                : FontWeight.normal,
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                            const SizedBox(width: 6),

                            // Web Search Toggle
                            InkWell(
                              onTap: () {
                                widget.onConfigChanged!(
                                  widget.config.copyWith(
                                    internetEnabled:
                                        !widget.config.internetEnabled,
                                  ),
                                );
                              },
                              borderRadius: BorderRadius.circular(4),
                              child: Container(
                                padding: const EdgeInsets.symmetric(
                                    horizontal: 6, vertical: 3),
                                decoration: BoxDecoration(
                                  color: widget.config.internetEnabled
                                      ? AppColors.primaryGlow
                                      : AppColors.surfaceHover,
                                  borderRadius: BorderRadius.circular(4),
                                  border: Border.all(
                                    color: widget.config.internetEnabled
                                        ? AppColors.primary
                                            .withValues(alpha: 0.4)
                                        : AppColors.border,
                                  ),
                                ),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Icon(
                                      widget.config.internetEnabled
                                          ? Icons.language
                                          : Icons.language_outlined,
                                      size: 11,
                                      color: widget.config.internetEnabled
                                          ? AppColors.primary
                                          : AppColors.textMuted,
                                    ),
                                    const SizedBox(width: 4),
                                    Text(
                                      widget.config.internetEnabled
                                          ? 'Web: Active'
                                          : 'Web: Offline',
                                      style: AppTypography.monoSmall.copyWith(
                                        fontSize: 9.5,
                                        color: widget.config.internetEnabled
                                            ? AppColors.primary
                                            : AppColors.textMuted,
                                        fontWeight:
                                            widget.config.internetEnabled
                                                ? FontWeight.w600
                                                : FontWeight.normal,
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ],
                    // Active Action / Waiting Indicator above the text box
                    if (widget.isGenerating ||
                        widget.isThinking ||
                        widget.toolEvents.any((t) => t['output'] == null)) ...[
                      Padding(
                        padding: const EdgeInsets.only(bottom: 6),
                        child: Row(
                          children: [
                            Flexible(
                              child: Container(
                                padding: const EdgeInsets.symmetric(
                                    horizontal: 8, vertical: 3),
                                decoration: BoxDecoration(
                                  color: AppColors.surfaceHover,
                                  borderRadius: BorderRadius.circular(12),
                                  border: Border.all(
                                    color: AppColors.primary
                                        .withValues(alpha: 0.35),
                                    width: 1,
                                  ),
                                ),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    const SizedBox(
                                      width: 10,
                                      height: 10,
                                      child: CircularProgressIndicator(
                                        strokeWidth: 1.5,
                                        valueColor:
                                            AlwaysStoppedAnimation<Color>(
                                                AppColors.primary),
                                      ),
                                    ),
                                    const SizedBox(width: 6),
                                    Flexible(
                                      child: Text(
                                        _getActiveActionLabel(),
                                        overflow: TextOverflow.ellipsis,
                                        style: AppTypography.monoSmall.copyWith(
                                          fontSize: 10,
                                          color: AppColors.primary,
                                          fontWeight: FontWeight.w500,
                                        ),
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ],
                    Row(
                      children: [
                        Expanded(
                          child: TextField(
                            controller: _followUpController,
                            focusNode: _followUpFocusNode,
                            autofocus: true,
                            style: AppTypography.bodyRegular
                                .copyWith(fontSize: 12),
                            decoration: const InputDecoration(
                              hintText: 'Type follow-up... (Enter to send)',
                              isDense: true,
                              contentPadding: EdgeInsets.symmetric(
                                  horizontal: 10, vertical: 8),
                              border: InputBorder.none,
                              enabledBorder: InputBorder.none,
                              focusedBorder: InputBorder.none,
                              filled: false,
                            ),
                            onSubmitted: (_) => _submitFollowUp(),
                          ),
                        ),
                        IconButton(
                          icon:
                              const Icon(Icons.arrow_upward_rounded, size: 16),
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
                  ],
                ),
              ),
            ],
          ),
        ),

        // Center Edge Fused Pull Tab Button
        Positioned(
          left: isLeft ? null : 0,
          right: isLeft ? 0 : null,
          top: 0,
          bottom: 0,
          child: Center(
            child: Tooltip(
              message: 'Expand to Workspace',
              child: _AnimatedToggleArrow(
                isLeft: isLeft,
                onTap: widget.onExpandToDocked,
              ),
            ),
          ),
        ),
      ],
    );
  }
}

class _AnimatedToggleArrow extends StatefulWidget {
  final bool isLeft;
  final VoidCallback onTap;

  const _AnimatedToggleArrow({required this.isLeft, required this.onTap});

  @override
  State<_AnimatedToggleArrow> createState() => _AnimatedToggleArrowState();
}

class _AnimatedToggleArrowState extends State<_AnimatedToggleArrow> {
  bool _isHovered = false;

  @override
  Widget build(BuildContext context) {
    return MouseRegion(
      cursor: SystemMouseCursors.click,
      onEnter: (_) => setState(() => _isHovered = true),
      onExit: (_) => setState(() => _isHovered = false),
      child: GestureDetector(
        onTap: widget.onTap,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 180),
          curve: Curves.easeOutCubic,
          width: _isHovered ? 20 : 16,
          height: _isHovered ? 56 : 48,
          decoration: BoxDecoration(
            color: _isHovered
                ? AppColors.primary.withValues(alpha: 0.3)
                : AppColors.surfaceElevated.withValues(alpha: 0.95),
            borderRadius: widget.isLeft
                ? const BorderRadius.horizontal(left: Radius.circular(8))
                : const BorderRadius.horizontal(right: Radius.circular(8)),
            border: Border.all(
              color: _isHovered
                  ? AppColors.primary
                  : AppColors.primary.withValues(alpha: 0.4),
              width: _isHovered ? 1.4 : 1.0,
            ),
            boxShadow: [
              BoxShadow(
                color: _isHovered
                    ? AppColors.primaryGlow
                    : const Color(0x55000000),
                blurRadius: _isHovered ? 12 : 6,
                offset: const Offset(0, 2),
              ),
            ],
          ),
          child: Center(
            child: Icon(
              widget.isLeft ? Icons.chevron_right : Icons.chevron_left,
              size: 14,
              color: _isHovered ? Colors.white : AppColors.primary,
            ),
          ),
        ),
      ),
    );
  }
}
