import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/piertanova_logo.dart';

/// State 1 — Minimal floating command pill overlay with quick toggles.
class InputBarView extends StatefulWidget {
  final bool Function(String) onSubmit;
  final PiertanovaConfig config;
  final ValueChanged<PiertanovaConfig> onConfigChanged;
  final VoidCallback onExpandToDocked;
  final VoidCallback? onOpenSettings;
  final VoidCallback? onClose;

  const InputBarView({
    super.key,
    required this.onSubmit,
    required this.config,
    required this.onConfigChanged,
    required this.onExpandToDocked,
    this.onOpenSettings,
    this.onClose,
  });

  @override
  State<InputBarView> createState() => _InputBarViewState();
}

class _InputBarViewState extends State<InputBarView> {
  final TextEditingController _controller = TextEditingController();
  final FocusNode _focusNode = FocusNode();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _focusNode.requestFocus();
    });
  }

  @override
  void dispose() {
    _controller.dispose();
    _focusNode.dispose();
    super.dispose();
  }

  void _handleSubmit() {
    final text = _controller.text.trim();
    if (text.isNotEmpty) {
      final accepted = widget.onSubmit(text);
      if (accepted) {
        _controller.clear();
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) {
            _focusNode.requestFocus();
          }
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final hasThinking = !widget.config.disableThinking;
    final hasInternet = widget.config.internetEnabled;

    return Container(
      width: double.infinity,
      height: double.infinity,
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: AppColors.border, width: 1.2),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.max,
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          // Top Input Row
          Row(
            children: [
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onPanStart: (_) => WindowService().startDrag(),
                child: const MouseRegion(
                  cursor: SystemMouseCursors.move,
                  child: PiertanovaLogo(size: 22),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: TextField(
                  controller: _controller,
                  focusNode: _focusNode,
                  autofocus: true,
                  style: AppTypography.bodyRegular,
                  decoration: const InputDecoration(
                    hintText:
                        'Ask Piertanova anything... (Ctrl+Shift+Space to toggle)',
                    isDense: true,
                    contentPadding:
                        EdgeInsets.symmetric(horizontal: 0, vertical: 8),
                    border: InputBorder.none,
                    enabledBorder: InputBorder.none,
                    focusedBorder: InputBorder.none,
                    filled: false,
                  ),
                  onSubmitted: (_) => _handleSubmit(),
                ),
              ),
              IconButton(
                icon: const Icon(Icons.arrow_upward_rounded, size: 18),
                onPressed: _handleSubmit,
                style: IconButton.styleFrom(
                  backgroundColor: AppColors.primary,
                  foregroundColor: Colors.white,
                  minimumSize: const Size(30, 30),
                  padding: EdgeInsets.zero,
                ),
              ),
            ],
          ),
          const SizedBox(height: 6),

          // Bottom Quick Controls Bar
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              // Left: Thinking Switch & Internet Toggle
              Row(
                children: [
                  // Thinking Toggle Button
                  InkWell(
                    onTap: () {
                      widget.onConfigChanged(
                        widget.config.copyWith(
                          disableThinking: !widget.config.disableThinking,
                        ),
                      );
                    },
                    borderRadius: BorderRadius.circular(6),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                          horizontal: 8, vertical: 4),
                      decoration: BoxDecoration(
                        color: hasThinking
                            ? AppColors.warning.withValues(alpha: 0.15)
                            : AppColors.surfaceHover,
                        borderRadius: BorderRadius.circular(6),
                        border: Border.all(
                          color: hasThinking
                              ? AppColors.warning.withValues(alpha: 0.4)
                              : AppColors.border,
                        ),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            Icons.psychology,
                            size: 13,
                            color: hasThinking
                                ? AppColors.warning
                                : AppColors.textMuted,
                          ),
                          const SizedBox(width: 4),
                          Text(
                            hasThinking ? 'Thinking: ON' : 'Thinking: OFF',
                            style: AppTypography.monoSmall.copyWith(
                              fontSize: 10,
                              color: hasThinking
                                  ? AppColors.warning
                                  : AppColors.textMuted,
                              fontWeight: hasThinking
                                  ? FontWeight.w600
                                  : FontWeight.normal,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),

                  // Internet Kill Switch Toggle
                  InkWell(
                    onTap: () {
                      widget.onConfigChanged(
                        widget.config.copyWith(
                          internetEnabled: !widget.config.internetEnabled,
                        ),
                      );
                    },
                    borderRadius: BorderRadius.circular(6),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                          horizontal: 8, vertical: 4),
                      decoration: BoxDecoration(
                        color: hasInternet
                            ? AppColors.primaryGlow
                            : AppColors.surfaceHover,
                        borderRadius: BorderRadius.circular(6),
                        border: Border.all(
                          color: hasInternet
                              ? AppColors.primary.withValues(alpha: 0.4)
                              : AppColors.border,
                        ),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            hasInternet
                                ? Icons.language
                                : Icons.language_outlined,
                            size: 13,
                            color: hasInternet
                                ? AppColors.primary
                                : AppColors.textMuted,
                          ),
                          const SizedBox(width: 4),
                          Text(
                            hasInternet ? 'Web: Active' : 'Web: Offline',
                            style: AppTypography.monoSmall.copyWith(
                              fontSize: 10,
                              color: hasInternet
                                  ? AppColors.primary
                                  : AppColors.textMuted,
                              fontWeight: hasInternet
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

              // Right: Controls
              Row(
                children: [
                  Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 6, vertical: 3),
                    decoration: BoxDecoration(
                      color: AppColors.background,
                      borderRadius: BorderRadius.circular(4),
                      border: Border.all(color: AppColors.border),
                    ),
                    child: Text(
                      '${widget.config.contextLength ~/ 1024}K Safe',
                      style: AppTypography.monoSmall
                          .copyWith(fontSize: 10, color: AppColors.textMuted),
                    ),
                  ),
                  const SizedBox(width: 6),
                  Tooltip(
                    message: 'Expand to Full Workspace',
                    child: InkWell(
                      onTap: widget.onExpandToDocked,
                      borderRadius: BorderRadius.circular(4),
                      child: const Padding(
                        padding: EdgeInsets.all(4),
                        child: Icon(Icons.open_in_full,
                            size: 14, color: AppColors.textMuted),
                      ),
                    ),
                  ),
                  const SizedBox(width: 4),
                  if (widget.onOpenSettings != null)
                    Tooltip(
                      message: 'Settings',
                      child: InkWell(
                        onTap: widget.onOpenSettings,
                        borderRadius: BorderRadius.circular(4),
                        child: const Padding(
                          padding: EdgeInsets.all(4),
                          child: Icon(Icons.settings_outlined,
                              size: 14, color: AppColors.textMuted),
                        ),
                      ),
                    ),
                  const SizedBox(width: 4),
                  if (widget.onClose != null)
                    Tooltip(
                      message: 'Close',
                      child: InkWell(
                        onTap: widget.onClose,
                        borderRadius: BorderRadius.circular(4),
                        child: const Padding(
                          padding: EdgeInsets.all(4),
                          child: Icon(Icons.close,
                              size: 14, color: AppColors.textMuted),
                        ),
                      ),
                    ),
                ],
              ),
            ],
          ),
        ],
      ),
    );
  }
}
