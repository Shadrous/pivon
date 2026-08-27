import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_markdown/flutter_markdown.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';

/// 100ms-throttled Markdown view to maintain 60 FPS during 115+ tok/s generation.
class ThrottledMarkdownRenderer extends StatefulWidget {
  final String rawContent;
  final bool isStreaming;
  final VoidCallback? onStop;

  const ThrottledMarkdownRenderer({
    super.key,
    required this.rawContent,
    this.isStreaming = false,
    this.onStop,
  });

  @override
  State<ThrottledMarkdownRenderer> createState() =>
      _ThrottledMarkdownRendererState();
}

class _ThrottledMarkdownRendererState extends State<ThrottledMarkdownRenderer> {
  String _bufferedText = '';
  Timer? _flushTimer;

  @override
  void initState() {
    super.initState();
    _bufferedText = widget.rawContent;
  }

  @override
  void didUpdateWidget(covariant ThrottledMarkdownRenderer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.rawContent != oldWidget.rawContent) {
      if (widget.isStreaming) {
        _flushTimer ??= Timer(const Duration(milliseconds: 100), () {
          if (mounted) {
            setState(() {
              _bufferedText = widget.rawContent;
            });
            _flushTimer = null;
          }
        });
      } else {
        _flushTimer?.cancel();
        _flushTimer = null;
        _bufferedText = widget.rawContent;
      }
    }
  }

  @override
  void dispose() {
    _flushTimer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return RepaintBoundary(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _buildParsedContent(_bufferedText),
          if (widget.isStreaming && widget.onStop != null) ...[
            const SizedBox(height: 12),
            OutlinedButton.icon(
              onPressed: widget.onStop,
              icon: const Icon(Icons.stop_circle,
                  size: 14, color: AppColors.danger),
              label: Text('Stop Generation',
                  style:
                      AppTypography.caption.copyWith(color: AppColors.danger)),
              style: OutlinedButton.styleFrom(
                side: const BorderSide(color: AppColors.danger),
                padding:
                    const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildParsedContent(String text) {
    // Split on code fences to provide dedicated syntax header and copy button
    final parts = text.split('```');
    final widgets = <Widget>[];

    final styleSheet = MarkdownStyleSheet(
      p: AppTypography.bodyRegular.copyWith(height: 1.45),
      h1: AppTypography.titleLarge.copyWith(
          fontSize: 18,
          fontWeight: FontWeight.bold,
          color: AppColors.textPrimary),
      h2: AppTypography.titleMedium.copyWith(
          fontSize: 15.5,
          fontWeight: FontWeight.bold,
          color: AppColors.textPrimary),
      h3: AppTypography.titleMedium.copyWith(
          fontSize: 14,
          fontWeight: FontWeight.w600,
          color: AppColors.textPrimary),
      h4: AppTypography.bodyRegular.copyWith(
          fontSize: 13,
          fontWeight: FontWeight.w600,
          color: AppColors.textPrimary),
      strong: AppTypography.bodyRegular
          .copyWith(fontWeight: FontWeight.w700, color: AppColors.textPrimary),
      em: AppTypography.bodyRegular
          .copyWith(fontStyle: FontStyle.italic, color: AppColors.textPrimary),
      code: AppTypography.mono.copyWith(
        fontSize: 11.5,
        backgroundColor: AppColors.surfaceElevated,
        color: AppColors.primary,
      ),
      codeblockDecoration: BoxDecoration(
        color: AppColors.background,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: AppColors.border),
      ),
      codeblockPadding: const EdgeInsets.all(12),
      blockquote: AppTypography.bodyRegular.copyWith(
          color: AppColors.textSecondary, fontStyle: FontStyle.italic),
      blockquoteDecoration: BoxDecoration(
        border: Border(
            left: BorderSide(
                color: AppColors.primary.withValues(alpha: 0.6), width: 3)),
      ),
      blockquotePadding: const EdgeInsets.only(left: 12, top: 4, bottom: 4),
      listBullet: AppTypography.bodyRegular.copyWith(color: AppColors.primary),
      horizontalRuleDecoration: const BoxDecoration(
        border: Border(top: BorderSide(color: AppColors.divider)),
      ),
    );

    for (var i = 0; i < parts.length; i++) {
      final part = parts[i];
      if (part.isEmpty) continue;

      if (i % 2 == 1) {
        // Multi-line Code Block with Copy Button Header
        final lines = part.split('\n');
        final lang = lines.first.trim();
        final code = lines.skip(1).join('\n');

        widgets.add(
          Container(
            margin: const EdgeInsets.symmetric(vertical: 8),
            decoration: BoxDecoration(
              color: AppColors.background,
              borderRadius: BorderRadius.circular(8),
              border: Border.all(color: AppColors.border),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                // Code block header
                Container(
                  padding:
                      const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
                  decoration: const BoxDecoration(
                    border:
                        Border(bottom: BorderSide(color: AppColors.divider)),
                  ),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Text(
                        lang.isNotEmpty ? lang.toUpperCase() : 'CODE',
                        style: AppTypography.monoSmall
                            .copyWith(color: AppColors.primary),
                      ),
                      InkWell(
                        onTap: () {
                          Clipboard.setData(ClipboardData(text: code));
                          ScaffoldMessenger.of(context).showSnackBar(
                            const SnackBar(
                              content: Text('Copied code to clipboard'),
                              duration: Duration(seconds: 2),
                            ),
                          );
                        },
                        child: Row(
                          children: [
                            const Icon(Icons.copy,
                                size: 12, color: AppColors.textMuted),
                            const SizedBox(width: 4),
                            Text('Copy', style: AppTypography.monoSmall),
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: SelectableText(
                    code,
                    style: AppTypography.mono.copyWith(fontSize: 12),
                  ),
                ),
              ],
            ),
          ),
        );
      } else {
        // Full Rich Markdown Text
        widgets.add(
          MarkdownBody(
            data: part,
            selectable: true,
            styleSheet: styleSheet,
          ),
        );
      }
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: widgets,
    );
  }
}
