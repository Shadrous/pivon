import 'dart:async';

import 'package:flutter/material.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';
import 'thinking_pulse.dart';

/// A small drop-down button right above the agent's message
/// that allows the user to inspect the thought process with a slide animation.
class ThoughtProcessButton extends StatefulWidget {
  final String thought;
  final bool isThinking;
  final bool initialExpanded;

  const ThoughtProcessButton({
    super.key,
    required this.thought,
    this.isThinking = false,
    this.initialExpanded = false,
  });

  @override
  State<ThoughtProcessButton> createState() => _ThoughtProcessButtonState();
}

class _ThoughtProcessButtonState extends State<ThoughtProcessButton>
    with SingleTickerProviderStateMixin {
  late bool _isExpanded;

  @override
  void initState() {
    super.initState();
    _isExpanded = widget.initialExpanded || widget.isThinking;
  }

  @override
  void didUpdateWidget(ThoughtProcessButton oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.isThinking && !oldWidget.isThinking) {
      _isExpanded = true;
    }
  }

  @override
  Widget build(BuildContext context) {
    if (widget.thought.trim().isEmpty && !widget.isThinking) {
      return const SizedBox.shrink();
    }

    return Container(
      margin: const EdgeInsets.only(bottom: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          // Small drop-down toggle button
          InkWell(
            onTap: () => setState(() => _isExpanded = !_isExpanded),
            borderRadius: BorderRadius.circular(6),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              decoration: BoxDecoration(
                color: _isExpanded
                    ? AppColors.warning.withValues(alpha: 0.12)
                    : AppColors.surfaceElevated.withValues(alpha: 0.7),
                borderRadius: BorderRadius.circular(6),
                border: Border.all(
                  color: _isExpanded
                      ? AppColors.warning.withValues(alpha: 0.4)
                      : AppColors.border.withValues(alpha: 0.6),
                ),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (widget.isThinking) ...[
                    const ThinkingPulse(
                        label: 'Pondering...', isThinking: true),
                  ] else ...[
                    Icon(
                      Icons.psychology_outlined,
                      size: 13,
                      color:
                          _isExpanded ? AppColors.warning : AppColors.textMuted,
                    ),
                    const SizedBox(width: 5),
                    Flexible(
                      child: Text(
                        'Thought Process',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: AppTypography.monoSmall.copyWith(
                          fontSize: 10.5,
                          fontWeight:
                              _isExpanded ? FontWeight.w600 : FontWeight.w500,
                          color: _isExpanded
                              ? AppColors.warning
                              : AppColors.textMuted,
                        ),
                      ),
                    ),
                  ],
                  const SizedBox(width: 4),
                  AnimatedRotation(
                    turns: _isExpanded ? 0.5 : 0.0,
                    duration: const Duration(milliseconds: 200),
                    curve: Curves.easeOutCubic,
                    child: Icon(
                      Icons.keyboard_arrow_down_rounded,
                      size: 15,
                      color:
                          _isExpanded ? AppColors.warning : AppColors.textMuted,
                    ),
                  ),
                ],
              ),
            ),
          ),

          // Slide animated thought content container
          AnimatedSize(
            // Thought text grows while tokens arrive. Animating every height
            // change makes the panel perpetually chase its target size.
            duration: widget.isThinking
                ? Duration.zero
                : const Duration(milliseconds: 240),
            curve: Curves.easeOutCubic,
            alignment: Alignment.topCenter,
            child: _isExpanded
                ? Container(
                    width: double.infinity,
                    margin: const EdgeInsets.only(top: 6),
                    padding: const EdgeInsets.all(10),
                    decoration: BoxDecoration(
                      color: AppColors.background.withValues(alpha: 0.95),
                      borderRadius: BorderRadius.circular(8),
                      border: Border.all(
                        color: AppColors.warning.withValues(alpha: 0.25),
                      ),
                    ),
                    child: _ThrottledThoughtText(
                      text: widget.thought.trim().isNotEmpty
                          ? widget.thought.trim()
                          : (widget.isThinking
                              ? 'Analyzing query and determining optimal response...'
                              : ''),
                    ),
                  )
                : const SizedBox.shrink(),
          ),
        ],
      ),
    );
  }
}

/// Coalesces high-frequency thought tokens before laying out selectable text.
/// The main stream may deliver substantially more often than a display frame.
class _ThrottledThoughtText extends StatefulWidget {
  final String text;

  const _ThrottledThoughtText({required this.text});

  @override
  State<_ThrottledThoughtText> createState() => _ThrottledThoughtTextState();
}

class _ThrottledThoughtTextState extends State<_ThrottledThoughtText> {
  static const _flushInterval = Duration(milliseconds: 100);

  late String _displayedText = widget.text;
  Timer? _flushTimer;

  @override
  void didUpdateWidget(covariant _ThrottledThoughtText oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.text == oldWidget.text) return;

    _flushTimer ??= Timer(_flushInterval, () {
      _flushTimer = null;
      if (!mounted) return;
      setState(() => _displayedText = widget.text);
    });
  }

  @override
  void dispose() {
    _flushTimer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return SelectableText(
      _displayedText,
      style: AppTypography.monoSmall.copyWith(
        fontSize: 11,
        color: AppColors.textSecondary.withValues(alpha: 0.9),
        height: 1.45,
      ),
    );
  }
}
