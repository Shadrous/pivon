import 'package:flutter/material.dart';
import 'package:piertanova/data/models/knowledge_ingestion_stats_model.dart';
import 'package:piertanova/data/models/knowledge_search_result_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';

class KnowledgeIndexSummary extends StatelessWidget {
  final KnowledgeIngestionStatsModel stats;
  final String? folderPath;

  const KnowledgeIndexSummary({
    super.key,
    required this.stats,
    this.folderPath,
  });

  @override
  Widget build(BuildContext context) {
    final color =
        stats.hasPartialFailures ? AppColors.warning : AppColors.success;
    final fileLabel = stats.filesIndexed == 1 ? 'file' : 'files';
    final attentionLabel = stats.filesFailed == 1 ? 'file' : 'files';
    return Container(
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.07),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: color.withValues(alpha: 0.25)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            stats.hasPartialFailures
                ? 'Index completed with skipped files'
                : 'Index complete',
            style: AppTypography.titleMedium.copyWith(color: color),
          ),
          const SizedBox(height: 5),
          Text(
            '${stats.filesIndexed} $fileLabel indexed · ${stats.filesSkipped} skipped · '
            '${stats.chunksCreated} passages added · ${stats.filesRemoved} removed',
            style: AppTypography.bodySmall,
          ),
          if (folderPath != null) ...[
            const SizedBox(height: 4),
            SelectableText('Last completed folder: $folderPath',
                style: AppTypography.monoSmall),
          ],
          if (stats.filesFailed > 0 || stats.failures.isNotEmpty) ...[
            const SizedBox(height: 8),
            Text('${stats.filesFailed} $attentionLabel need attention',
                style:
                    AppTypography.bodySmall.copyWith(color: AppColors.warning)),
            const SizedBox(height: 3),
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 150),
              child: Scrollbar(
                child: ListView.builder(
                  shrinkWrap: true,
                  itemCount: stats.failures.length,
                  itemBuilder: (context, index) => Padding(
                    padding: const EdgeInsets.only(top: 4, right: 8),
                    child: SelectableText(stats.failures[index],
                        style: AppTypography.monoSmall),
                  ),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class KnowledgeResultTile extends StatelessWidget {
  final KnowledgeSearchResultModel result;

  const KnowledgeResultTile({super.key, required this.result});

  @override
  Widget build(BuildContext context) => Container(
        margin: const EdgeInsets.only(top: 8),
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: AppColors.surfaceElevated,
          borderRadius: BorderRadius.circular(10),
          border: Border.all(color: AppColors.border),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Icon(Icons.description_outlined,
                    color: AppColors.primary, size: 17),
                const SizedBox(width: 8),
                Expanded(
                  child: SelectableText(
                    result.documentPath,
                    style: AppTypography.monoSmall.copyWith(
                      color: AppColors.textSecondary,
                    ),
                  ),
                ),
                Text(
                  'lines ${result.startLine}–${result.endLine}',
                  style: AppTypography.caption,
                ),
              ],
            ),
            const SizedBox(height: 8),
            SelectableText(result.content, style: AppTypography.bodyRegular),
            const SizedBox(height: 6),
            Text('Match score ${result.score.toStringAsFixed(3)}',
                style: AppTypography.monoSmall),
          ],
        ),
      );
}

class KnowledgeEmptyState extends StatelessWidget {
  final String title;
  final String message;
  final IconData icon;

  const KnowledgeEmptyState({
    super.key,
    required this.title,
    required this.message,
    required this.icon,
  });

  @override
  Widget build(BuildContext context) => Container(
        width: double.infinity,
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 16),
        decoration: BoxDecoration(
          color: AppColors.surfaceElevated,
          borderRadius: BorderRadius.circular(10),
          border: Border.all(color: AppColors.border),
        ),
        child: Row(
          children: [
            Icon(icon, color: AppColors.textMuted, size: 20),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, style: AppTypography.bodyRegular),
                  const SizedBox(height: 2),
                  Text(message, style: AppTypography.caption),
                ],
              ),
            ),
          ],
        ),
      );
}

String friendlyKnowledgeError(Object error) {
  final message = error.toString();
  if (message.toLowerCase().contains('rag index requires rebuild')) {
    return 'The knowledge index needs rebuilding. Choose a folder to refresh the index.';
  }
  if (message.toLowerCase().contains('embedding backend unavailable') ||
      message.toLowerCase().contains('embedding backend is missing')) {
    return 'The CPU embedding backend is unavailable. Open embedding setup, then retry.';
  }
  return message;
}
