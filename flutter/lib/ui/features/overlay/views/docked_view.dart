import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/models/session_model.dart';
import 'package:piertanova/data/models/skill_model.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/action_badge_accordion.dart';
import 'package:piertanova/ui/core/widgets/context_meter.dart';
import 'package:piertanova/ui/core/widgets/thought_process_button.dart';
import 'package:piertanova/ui/core/widgets/throttled_markdown_renderer.dart';
import 'package:piertanova/ui/features/skills/widgets/skill_manifest_dialog.dart';

/// State 3 — Full Three-Pane Desktop Assistant Workspace.
class DockedView extends StatefulWidget {
  final List<SessionRecord> sessions;
  final String activeSessionId;
  final ValueChanged<String> onSelectSession;
  final VoidCallback onNewSession;
  final List<Map<String, dynamic>> messages;
  final String activePrompt;
  final String streamingResponse;
  final String thoughtStream;
  final bool isGenerating;
  final bool isThinking;
  final List<Map<String, dynamic>> toolEvents;
  final ContextStats contextStats;
  final List<SkillManifest> skills;
  final PiertanovaConfig config;
  final HardwareProfile hardwareProfile;
  final ValueChanged<String> onSubmitPrompt;
  final VoidCallback onStop;
  final VoidCallback onOpenSettings;
  final ValueChanged<SkillManifest> onInstallSkill;
  final ValueChanged<PiertanovaConfig>? onConfigChanged;

  const DockedView({
    super.key,
    required this.sessions,
    required this.activeSessionId,
    required this.onSelectSession,
    required this.onNewSession,
    required this.messages,
    required this.activePrompt,
    required this.streamingResponse,
    required this.thoughtStream,
    required this.isGenerating,
    required this.isThinking,
    required this.toolEvents,
    required this.contextStats,
    required this.skills,
    required this.config,
    required this.hardwareProfile,
    required this.onSubmitPrompt,
    required this.onStop,
    required this.onOpenSettings,
    required this.onInstallSkill,
    this.onConfigChanged,
  });

  @override
  State<DockedView> createState() => _DockedViewState();
}

class _DockedViewState extends State<DockedView> {
  final TextEditingController _promptController = TextEditingController();
  final FocusNode _promptFocusNode = FocusNode();
  bool _isSidebarCollapsed = false;
  bool _isInspectorCollapsed = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _promptFocusNode.requestFocus();
      }
    });
  }

  @override
  void didUpdateWidget(covariant DockedView oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Desktop ergonomics: Automatically refocus the prompt field when streaming finishes
    if (oldWidget.isGenerating && !widget.isGenerating) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          _promptFocusNode.requestFocus();
        }
      });
    }
  }

  @override
  void dispose() {
    _promptController.dispose();
    _promptFocusNode.dispose();
    super.dispose();
  }

  void _handleSend() {
    final text = _promptController.text.trim();
    if (text.isNotEmpty) {
      widget.onSubmitPrompt(text);
      _promptController.clear();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          _promptFocusNode.requestFocus();
        }
      });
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

  Future<void> _exportDesktopDebugLog() async {
    try {
      final path = await RustBridgeService().exportDebugLogToDesktop(
        sessionId: widget.activeSessionId,
        messages: widget.messages,
        activeThought: widget.thoughtStream,
      );
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Row(
              children: [
                const Icon(Icons.check_circle_outline,
                    color: AppColors.success, size: 16),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    'Debug log (.md) with thoughts written to Desktop: $path',
                    style: AppTypography.monoSmall.copyWith(fontSize: 11),
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
              ],
            ),
            backgroundColor: const Color(0xFF1E293B),
            duration: const Duration(seconds: 5),
            behavior: SnackBarBehavior.floating,
            action: SnackBarAction(
              label: 'OPEN',
              textColor: AppColors.primary,
              onPressed: () => RustBridgeService().openDesktopDirectory(),
            ),
          ),
        );
      }
    } catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text('Failed to export debug log: $e'),
            backgroundColor: AppColors.danger,
          ),
        );
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    return Container(
      color: AppColors.background,
      child: Row(
        children: [
          // 1. Left Pane: Collapsible Session Tree & History (Glitch-free drawer animation)
          AnimatedContainer(
            duration: const Duration(milliseconds: 240),
            curve: Curves.easeOutCubic,
            width: _isSidebarCollapsed ? 56 : 240,
            decoration: const BoxDecoration(
              color: AppColors.surface,
              border: Border(right: BorderSide(color: AppColors.divider)),
            ),
            child: ClipRect(
              child: AnimatedSwitcher(
                duration: const Duration(milliseconds: 180),
                switchInCurve: Curves.easeOut,
                switchOutCurve: Curves.easeIn,
                child: _isSidebarCollapsed
                    ? _buildCollapsedSidebar()
                    : _buildExpandedSidebar(),
              ),
            ),
          ),

          // 2. Center Pane: Conversation Area (Expanded)
          Expanded(
            child: Column(
              children: [
                // Center Pane Top Header with Collapsible Toggles
                Container(
                  height: 36,
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  decoration: const BoxDecoration(
                    color: AppColors.surface,
                    border:
                        Border(bottom: BorderSide(color: AppColors.divider)),
                  ),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Flexible(
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            IconButton(
                              icon: Icon(
                                _isSidebarCollapsed
                                    ? Icons.menu_open_rounded
                                    : Icons.menu_rounded,
                                size: 16,
                                color: AppColors.textSecondary,
                              ),
                              tooltip: _isSidebarCollapsed
                                  ? 'Expand Sessions'
                                  : 'Collapse Sessions',
                              padding: EdgeInsets.zero,
                              constraints: const BoxConstraints(
                                  minWidth: 28, minHeight: 28),
                              onPressed: () => setState(() =>
                                  _isSidebarCollapsed = !_isSidebarCollapsed),
                            ),
                            const SizedBox(width: 8),
                            Flexible(
                              child: Text(
                                'Conversation',
                                style: AppTypography.caption
                                    .copyWith(fontWeight: FontWeight.w600),
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                          ],
                        ),
                      ),
                      Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          IconButton(
                            icon: const Icon(
                              Icons.bug_report_outlined,
                              size: 16,
                              color: AppColors.textMuted,
                            ),
                            tooltip:
                                'Export Session Debug Log with Thoughts (.md) to Desktop',
                            padding: EdgeInsets.zero,
                            constraints: const BoxConstraints(
                                minWidth: 28, minHeight: 28),
                            onPressed: _exportDesktopDebugLog,
                          ),
                          const SizedBox(width: 4),
                          IconButton(
                            icon: Icon(
                              _isInspectorCollapsed
                                  ? Icons.view_sidebar_outlined
                                  : Icons.view_sidebar_rounded,
                              size: 16,
                              color: _isInspectorCollapsed
                                  ? AppColors.textMuted
                                  : AppColors.primary,
                            ),
                            tooltip: _isInspectorCollapsed
                                ? 'Show Inspector (Context & Skills)'
                                : 'Hide Inspector',
                            padding: EdgeInsets.zero,
                            constraints: const BoxConstraints(
                                minWidth: 28, minHeight: 28),
                            onPressed: () => setState(() =>
                                _isInspectorCollapsed = !_isInspectorCollapsed),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),

                // Message List
                Expanded(
                  child: ListView(
                    padding: const EdgeInsets.all(20),
                    children: [
                      for (final msg in widget.messages) ...[
                        _buildMessageBubble(msg),
                        const SizedBox(height: 12),
                      ],

                      // Active turn (only rendered during generation)
                      if (widget.isGenerating &&
                          widget.activePrompt.isNotEmpty) ...[
                        _buildMessageBubble({
                          'role': 'user',
                          'content': widget.activePrompt,
                        }),
                        const SizedBox(height: 12),
                      ],

                      // Active Turn Thinking Dropdown & Tool Badges
                      if (widget.thoughtStream.isNotEmpty ||
                          widget.isThinking) ...[
                        ThoughtProcessButton(
                          thought: widget.thoughtStream,
                          isThinking: widget.isThinking,
                        ),
                        const SizedBox(height: 8),
                      ],

                      for (final evt in widget.toolEvents) ...[
                        ActionBadgeAccordion(
                          title: 'Tool: ${evt['tool_name'] ?? 'Operation'}',
                          toolArguments:
                              evt['arguments'] as Map<String, dynamic>?,
                          toolOutput: evt['output'] as String?,
                          isRunning: evt['output'] == null,
                          badgeColor: AppColors.toolAccent,
                          icon: Icons.build_circle_outlined,
                        ),
                        const SizedBox(height: 8),
                      ],

                      if (widget.streamingResponse.isNotEmpty ||
                          widget.isGenerating) ...[
                        Container(
                          padding: const EdgeInsets.all(14),
                          decoration: BoxDecoration(
                            color: AppColors.surface,
                            borderRadius: BorderRadius.circular(10),
                            border: Border.all(color: AppColors.border),
                          ),
                          child: ThrottledMarkdownRenderer(
                            rawContent: widget.streamingResponse.isNotEmpty
                                ? widget.streamingResponse
                                : 'Thinking...',
                            isStreaming: widget.isGenerating,
                            onStop: widget.onStop,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),

                // Prompt Input Box
                Container(
                  padding: const EdgeInsets.all(12),
                  decoration: const BoxDecoration(
                    color: AppColors.surface,
                    border: Border(top: BorderSide(color: AppColors.divider)),
                  ),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      if (widget.onConfigChanged != null) ...[
                        Padding(
                          padding: const EdgeInsets.only(bottom: 8),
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
                                borderRadius: BorderRadius.circular(6),
                                child: Container(
                                  padding: const EdgeInsets.symmetric(
                                      horizontal: 8, vertical: 4),
                                  decoration: BoxDecoration(
                                    color: !widget.config.disableThinking
                                        ? AppColors.warning
                                            .withValues(alpha: 0.15)
                                        : AppColors.surfaceHover,
                                    borderRadius: BorderRadius.circular(6),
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
                                        size: 13,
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
                                          fontSize: 10,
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
                              const SizedBox(width: 8),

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
                                borderRadius: BorderRadius.circular(6),
                                child: Container(
                                  padding: const EdgeInsets.symmetric(
                                      horizontal: 8, vertical: 4),
                                  decoration: BoxDecoration(
                                    color: widget.config.internetEnabled
                                        ? AppColors.primaryGlow
                                        : AppColors.surfaceHover,
                                    borderRadius: BorderRadius.circular(6),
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
                                        size: 13,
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
                                          fontSize: 10,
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
                          widget.toolEvents
                              .any((t) => t['output'] == null)) ...[
                        Padding(
                          padding: const EdgeInsets.only(bottom: 8),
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
                                          style:
                                              AppTypography.monoSmall.copyWith(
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
                              controller: _promptController,
                              focusNode: _promptFocusNode,
                              autofocus: true,
                              style: AppTypography.bodyRegular,
                              decoration: InputDecoration(
                                hintText: 'Message Piertanova...',
                                isDense: true,
                                suffixIcon: IconButton(
                                  icon: const Icon(Icons.arrow_upward_rounded,
                                      size: 16),
                                  onPressed: _handleSend,
                                  style: IconButton.styleFrom(
                                    backgroundColor: AppColors.primary,
                                    foregroundColor: Colors.white,
                                    minimumSize: const Size(28, 28),
                                    padding: EdgeInsets.zero,
                                  ),
                                ),
                              ),
                              onSubmitted: (_) => _handleSend(),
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

          // 3. Right Pane: Collapsible Context Meter & Skills Catalog (300px)
          AnimatedContainer(
            duration: const Duration(milliseconds: 240),
            curve: Curves.easeOutCubic,
            width: _isInspectorCollapsed ? 0 : 300,
            decoration: const BoxDecoration(
              color: AppColors.surface,
              border: Border(left: BorderSide(color: AppColors.divider)),
            ),
            child: ClipRect(
              child: OverflowBox(
                minWidth: 300,
                maxWidth: 300,
                alignment: Alignment.topLeft,
                child: ListView(
                  padding: const EdgeInsets.all(14),
                  children: [
                    // Context Meter
                    ContextMeter(stats: widget.contextStats),
                    const SizedBox(height: 16),
                    const Divider(color: AppColors.divider),
                    const SizedBox(height: 12),

                    // Skills Store Section
                    Row(
                      mainAxisAlignment: MainAxisAlignment.spaceBetween,
                      children: [
                        Flexible(
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              const Icon(Icons.extension_outlined,
                                  size: 15, color: AppColors.primary),
                              const SizedBox(width: 6),
                              Flexible(
                                child: Text(
                                  'SKILLS STORE',
                                  style: AppTypography.caption,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                            ],
                          ),
                        ),
                        Text('${widget.skills.length} available',
                            style: AppTypography.monoSmall),
                      ],
                    ),
                    const SizedBox(height: 10),

                    for (final skill in widget.skills) ...[
                      Container(
                        margin: const EdgeInsets.only(bottom: 10),
                        padding: const EdgeInsets.all(10),
                        decoration: BoxDecoration(
                          color: AppColors.surfaceElevated,
                          borderRadius: BorderRadius.circular(8),
                          border: Border.all(color: AppColors.border),
                        ),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Row(
                              mainAxisAlignment: MainAxisAlignment.spaceBetween,
                              children: [
                                Text(skill.name,
                                    style: AppTypography.titleMedium
                                        .copyWith(fontSize: 12.5)),
                                InkWell(
                                  onTap: () {
                                    showDialog(
                                      context: context,
                                      builder: (ctx) => SkillManifestDialog(
                                        skill: skill,
                                        onInstall: () =>
                                            widget.onInstallSkill(skill),
                                      ),
                                    );
                                  },
                                  child: Container(
                                    padding: const EdgeInsets.symmetric(
                                        horizontal: 6, vertical: 2),
                                    decoration: BoxDecoration(
                                      color: skill.isInstalled
                                          ? AppColors.surfaceHover
                                          : AppColors.primaryGlow,
                                      borderRadius: BorderRadius.circular(4),
                                    ),
                                    child: Text(
                                      skill.isInstalled
                                          ? 'Installed'
                                          : 'Install',
                                      style: AppTypography.monoSmall.copyWith(
                                        fontSize: 9.5,
                                        color: skill.isInstalled
                                            ? AppColors.textMuted
                                            : AppColors.primary,
                                      ),
                                    ),
                                  ),
                                ),
                              ],
                            ),
                            const SizedBox(height: 4),
                            Text(
                              skill.description,
                              style:
                                  AppTypography.caption.copyWith(fontSize: 11),
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                            ),
                          ],
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildMessageBubble(Map<String, dynamic> msg) {
    final isUser = msg['role'] == 'user';
    final content = msg['content'] as String? ?? '';

    return Align(
      alignment: isUser ? Alignment.centerRight : Alignment.centerLeft,
      child: Container(
        constraints: const BoxConstraints(maxWidth: 680),
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(
          color: isUser ? AppColors.surfaceElevated : AppColors.surface,
          borderRadius: BorderRadius.circular(10),
          border:
              Border.all(color: isUser ? AppColors.border : AppColors.border),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  isUser ? Icons.person : Icons.auto_awesome,
                  size: 13,
                  color: isUser ? AppColors.primary : AppColors.textSecondary,
                ),
                const SizedBox(width: 6),
                Text(
                  isUser ? 'You' : 'Piertanova',
                  style: AppTypography.caption.copyWith(
                    fontWeight: FontWeight.bold,
                    color: isUser ? AppColors.primary : AppColors.textPrimary,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            if (isUser)
              SelectableText(
                content,
                style: AppTypography.bodyRegular,
              )
            else ...[
              if (msg.containsKey('thought') &&
                  (msg['thought'] as String).isNotEmpty) ...[
                ThoughtProcessButton(
                  thought: msg['thought'] as String,
                  initialExpanded: false,
                ),
                const SizedBox(height: 6),
              ],
              ThrottledMarkdownRenderer(
                rawContent: content,
                isStreaming: false,
              ),
            ],
          ],
        ),
      ),
    );
  }

  Widget _buildCollapsedSidebar() {
    return SizedBox(
      key: const ValueKey('CollapsedSidebar'),
      width: 56,
      child: Column(
        children: [
          const SizedBox(height: 8),
          IconButton(
            icon: const Icon(Icons.view_sidebar_outlined, size: 18),
            tooltip: 'Expand Sessions',
            onPressed: () => setState(() => _isSidebarCollapsed = false),
            color: AppColors.textMuted,
          ),
          const SizedBox(height: 4),
          IconButton(
            icon: const Icon(Icons.add_comment_outlined, size: 18),
            tooltip: 'New Session',
            onPressed: widget.onNewSession,
            color: AppColors.primary,
          ),
          const Divider(color: AppColors.divider, height: 16),
          Expanded(
            child: ListView.builder(
              itemCount: widget.sessions.length,
              itemBuilder: (context, idx) {
                final sess = widget.sessions[idx];
                final isSelected = sess.id == widget.activeSessionId;
                return Tooltip(
                  message: sess.title,
                  child: IconButton(
                    icon: Icon(
                      Icons.chat_bubble_outline,
                      size: 16,
                      color:
                          isSelected ? AppColors.primary : AppColors.textMuted,
                    ),
                    onPressed: () => widget.onSelectSession(sess.id),
                  ),
                );
              },
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildExpandedSidebar() {
    return OverflowBox(
      key: const ValueKey('ExpandedSidebar'),
      alignment: Alignment.topLeft,
      minWidth: 240,
      maxWidth: 240,
      child: SizedBox(
        width: 240,
        child: Column(
          children: [
            Padding(
              padding: const EdgeInsets.all(10),
              child: Row(
                children: [
                  Expanded(
                    child: ElevatedButton.icon(
                      onPressed: widget.onNewSession,
                      icon: const Icon(Icons.add, size: 15),
                      label: const Text('New Session',
                          style: TextStyle(fontSize: 12)),
                      style: ElevatedButton.styleFrom(
                        backgroundColor: AppColors.primary,
                        foregroundColor: Colors.white,
                        minimumSize: const Size(0, 34),
                        padding: const EdgeInsets.symmetric(horizontal: 10),
                      ),
                    ),
                  ),
                  const SizedBox(width: 6),
                  IconButton(
                    icon: const Icon(Icons.view_sidebar_outlined, size: 17),
                    tooltip: 'Collapse Sidebar',
                    onPressed: () => setState(() => _isSidebarCollapsed = true),
                    color: AppColors.textMuted,
                    padding: EdgeInsets.zero,
                    constraints:
                        const BoxConstraints(minWidth: 32, minHeight: 32),
                  ),
                ],
              ),
            ),
            const Divider(color: AppColors.divider, height: 1),
            Expanded(
              child: ListView.builder(
                itemCount: widget.sessions.length,
                itemBuilder: (context, idx) {
                  final sess = widget.sessions[idx];
                  final isSelected = sess.id == widget.activeSessionId;
                  return ListTile(
                    dense: true,
                    selected: isSelected,
                    selectedTileColor: AppColors.surfaceElevated,
                    leading: Icon(
                      Icons.chat_bubble_outline,
                      size: 14,
                      color:
                          isSelected ? AppColors.primary : AppColors.textMuted,
                    ),
                    title: Text(
                      sess.title,
                      style: AppTypography.bodySmall.copyWith(
                        fontWeight:
                            isSelected ? FontWeight.w600 : FontWeight.normal,
                        color: isSelected
                            ? AppColors.textPrimary
                            : AppColors.textSecondary,
                      ),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    onTap: () => widget.onSelectSession(sess.id),
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}
