import 'dart:async';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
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
              icon: const Icon(Icons.stop_circle, size: 14, color: AppColors.danger),
              label: Text('Stop Generation', style: AppTypography.caption.copyWith(color: AppColors.danger)),
              style: OutlinedButton.styleFrom(
                side: const BorderSide(color: AppColors.danger),
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildParsedContent(String text) {
    // Simple block splitter for code snippets vs text
    final parts = text.split('```');
    final widgets = <Widget>[];

    for (var i = 0; i < parts.length; i++) {
      final part = parts[i];
      if (part.isEmpty) continue;

      if (i % 2 == 1) {
        // Code Block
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
                  padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
                  decoration: const BoxDecoration(
                    border: Border(bottom: BorderSide(color: AppColors.divider)),
                  ),
                  child: Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Text(
                        lang.isNotEmpty ? lang.toUpperCase() : 'CODE',
                        style: AppTypography.monoSmall.copyWith(color: AppColors.primary),
                      ),
                      InkWell(
                        onTap: () {
                          Clipboard.setData(ClipboardData(text: code));
                          ScaffoldMessenger.of(context).showSnackBar(
                            const SnackBar(content: Text('Copied code to clipboard')),
                          );
                        },
                        child: Row(
                          children: [
                            const Icon(Icons.copy, size: 12, color: AppColors.textMuted),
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
        // Regular Markdown / Text
        widgets.add(
          SelectableText(
            part,
            style: AppTypography.bodyRegular,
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
