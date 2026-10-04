import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:piertanova/data/models/knowledge_embedding_status_model.dart';
import 'package:piertanova/data/models/knowledge_ingestion_stats_model.dart';
import 'package:piertanova/data/models/knowledge_search_result_model.dart';
import 'package:piertanova/data/repositories/knowledge_repository.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/features/knowledge/widgets/knowledge_result_widgets.dart';

typedef KnowledgeDirectoryPicker = Future<String?> Function();

Future<String?> pickKnowledgeDirectory() => getDirectoryPath();

/// Indexing and semantic search over the real Rust-owned knowledge store.
class KnowledgePanel extends StatefulWidget {
  final KnowledgeRepository repository;
  final VoidCallback onConfigureEmbedding;
  final KnowledgeDirectoryPicker pickDirectory;

  const KnowledgePanel({
    super.key,
    required this.repository,
    required this.onConfigureEmbedding,
    this.pickDirectory = pickKnowledgeDirectory,
  });

  @override
  State<KnowledgePanel> createState() => _KnowledgePanelState();
}

class _KnowledgePanelState extends State<KnowledgePanel> {
  final TextEditingController _queryController = TextEditingController();
  KnowledgeEmbeddingStatusModel? _embeddingStatus;
  KnowledgeIngestionStatsModel? _lastIndex;
  List<KnowledgeSearchResultModel>? _results;
  String? _resultsQuery;
  String? _statusError;
  String? _indexError;
  String? _searchError;
  String? _failedSearchQuery;
  String? _indexedFolder;
  String? _lastSuccessfulIndexFolder;
  bool _hasSearchQuery = false;
  bool _loadingStatus = true;
  int _statusRequestGeneration = 0;
  bool _pickingFolder = false;
  bool _indexing = false;
  bool _searching = false;

  @override
  void initState() {
    super.initState();
    _refreshEmbeddingStatus();
  }

  @override
  void dispose() {
    _queryController.dispose();
    super.dispose();
  }

  Future<void> _refreshEmbeddingStatus() async {
    if (_loadingStatus && _statusRequestGeneration > 0) return;
    final generation = ++_statusRequestGeneration;
    setState(() {
      _loadingStatus = true;
      _statusError = null;
    });
    try {
      final status = await widget.repository.getEmbeddingBackendStatus();
      if (mounted && generation == _statusRequestGeneration) {
        setState(() => _embeddingStatus = status);
      }
    } catch (error) {
      if (mounted && generation == _statusRequestGeneration) {
        setState(() => _statusError = 'Status unavailable: $error');
      }
    } finally {
      if (mounted && generation == _statusRequestGeneration) {
        setState(() => _loadingStatus = false);
      }
    }
  }

  Future<void> _chooseAndIndexFolder() async {
    if (_pickingFolder || _indexing) return;
    setState(() {
      _pickingFolder = true;
      _indexError = null;
    });
    try {
      final path = await widget.pickDirectory();
      if (!mounted || path == null || path.trim().isEmpty) return;
      await _indexFolder(path);
    } catch (error) {
      if (mounted) {
        setState(() => _indexError = 'Could not choose folder: $error');
      }
    } finally {
      if (mounted) setState(() => _pickingFolder = false);
    }
  }

  Future<void> _indexFolder(String path) async {
    if (_indexing || path.trim().isEmpty) return;
    setState(() {
      _indexing = true;
      _indexError = null;
      _indexedFolder = path;
    });
    try {
      final stats = await widget.repository.indexFolder(path);
      if (mounted) {
        setState(() {
          _lastIndex = stats;
          _lastSuccessfulIndexFolder = path;
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() => _indexError = friendlyKnowledgeError(error));
      }
    } finally {
      if (mounted) setState(() => _indexing = false);
    }
  }

  Future<void> _search() async {
    final query = _queryController.text.trim();
    if (_searching || query.isEmpty || !_embeddingReady) return;
    setState(() {
      _searching = true;
      _searchError = null;
      _failedSearchQuery = null;
    });
    try {
      final results = await widget.repository.search(query);
      if (mounted) {
        setState(() {
          _results = List.unmodifiable(results);
          _resultsQuery = query;
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _searchError = friendlyKnowledgeError(error);
          _failedSearchQuery = query;
        });
      }
    } finally {
      if (mounted) setState(() => _searching = false);
    }
  }

  bool get _embeddingReady =>
      _statusError == null &&
      _embeddingStatus?.phase == KnowledgeEmbeddingPhase.ready;

  @override
  Widget build(BuildContext context) {
    return FocusTraversalGroup(
      child: LayoutBuilder(
        builder: (context, constraints) => SingleChildScrollView(
          padding: const EdgeInsets.all(18),
          child: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 920),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _buildHeading(),
                  const SizedBox(height: 14),
                  _buildEmbeddingCard(),
                  const SizedBox(height: 18),
                  _buildIndexingCard(),
                  const SizedBox(height: 18),
                  _buildSearchCard(constraints.maxWidth),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildHeading() => Row(
        children: [
          Container(
            width: 40,
            height: 40,
            decoration: BoxDecoration(
              color: AppColors.primaryGlow,
              borderRadius: BorderRadius.circular(12),
              border: Border.all(color: AppColors.borderHover),
            ),
            child: const Icon(Icons.auto_stories_outlined,
                color: AppColors.primary),
          ),
          const SizedBox(width: 12),
          const Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('Knowledge base', style: AppTypography.titleLarge),
                SizedBox(height: 3),
                Text('Index local folders and search their contents.',
                    style: AppTypography.bodySmall),
              ],
            ),
          ),
        ],
      );

  Widget _buildEmbeddingCard() {
    final status = _embeddingStatus;
    final phase = status?.phase;
    final color = switch (phase) {
      KnowledgeEmbeddingPhase.ready => AppColors.success,
      KnowledgeEmbeddingPhase.starting => AppColors.warning,
      KnowledgeEmbeddingPhase.failed ||
      KnowledgeEmbeddingPhase.missing =>
        AppColors.warning,
      _ => AppColors.textMuted,
    };
    final title = _statusError != null
        ? 'CPU search status unavailable'
        : switch (phase) {
            KnowledgeEmbeddingPhase.ready => 'CPU search is ready',
            KnowledgeEmbeddingPhase.starting => 'CPU search is starting',
            KnowledgeEmbeddingPhase.missing => 'Embedding model needs setup',
            KnowledgeEmbeddingPhase.failed => 'CPU search needs attention',
            _ =>
              _loadingStatus ? 'Checking CPU search' : 'CPU search unavailable',
          };
    final message = _statusError != null
        ? 'The Rust runtime could not report current embedding readiness.'
        : switch (phase) {
            KnowledgeEmbeddingPhase.ready =>
              'Semantic search and indexing use the configured CPU embedding backend.',
            KnowledgeEmbeddingPhase.starting =>
              'The Rust runtime is bringing the CPU embedding backend online.',
            KnowledgeEmbeddingPhase.missing =>
              'Choose or install the embedding model in Setup before indexing.',
            KnowledgeEmbeddingPhase.failed =>
              'The CPU embedding backend could not start. Check its setup and retry.',
            _ => 'The Rust runtime has not reported embedding readiness yet.',
          };

    return _card(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(Icons.circle, size: 10, color: color),
              const SizedBox(width: 9),
              Expanded(child: Text(title, style: AppTypography.titleMedium)),
              IconButton(
                tooltip: _loadingStatus
                    ? 'Checking embedding status'
                    : 'Refresh status',
                onPressed: _loadingStatus ? null : _refreshEmbeddingStatus,
                icon: _loadingStatus
                    ? const SizedBox(
                        width: 16,
                        height: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.refresh, size: 18),
              ),
            ],
          ),
          const SizedBox(height: 6),
          Text(message, style: AppTypography.bodyRegular),
          if (status?.detail != null && status!.detail!.isNotEmpty) ...[
            const SizedBox(height: 5),
            SelectableText(status.detail!, style: AppTypography.caption),
          ],
          if (_statusError != null) ...[
            const SizedBox(height: 8),
            _inlineError(_statusError!, onRetry: _refreshEmbeddingStatus),
          ],
          if (!_embeddingReady && !_loadingStatus) ...[
            const SizedBox(height: 10),
            Align(
              alignment: Alignment.centerLeft,
              child: OutlinedButton.icon(
                onPressed: widget.onConfigureEmbedding,
                icon: const Icon(Icons.tune, size: 17),
                label: const Text('Open embedding setup'),
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildIndexingCard() => _card(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Index a folder', style: AppTypography.titleMedium),
            const SizedBox(height: 5),
            const Text(
              'Piertanova reads supported local files and records any files it cannot index.',
              style: AppTypography.bodyRegular,
            ),
            if (_indexedFolder != null) ...[
              const SizedBox(height: 8),
              SelectableText(_indexedFolder!, style: AppTypography.monoSmall),
            ],
            if (_indexing) ...[
              const SizedBox(height: 14),
              const LinearProgressIndicator(minHeight: 3),
              const SizedBox(height: 8),
              const Text('Indexing with the Rust runtime…',
                  style: AppTypography.caption),
            ],
            if (_indexError != null) ...[
              const SizedBox(height: 12),
              _inlineError(_indexError!, onRetry: _retryIndex),
            ],
            if (_lastIndex case final result?) ...[
              const SizedBox(height: 12),
              KnowledgeIndexSummary(
                stats: result,
                folderPath: _lastSuccessfulIndexFolder,
              ),
            ],
            const SizedBox(height: 14),
            Wrap(
              spacing: 10,
              runSpacing: 8,
              children: [
                FilledButton.icon(
                  onPressed: _indexing || _pickingFolder || !_embeddingReady
                      ? null
                      : _chooseAndIndexFolder,
                  icon: _pickingFolder || _indexing
                      ? const SizedBox(
                          width: 15,
                          height: 15,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Icon(Icons.folder_open, size: 18),
                  label: Text(_indexing ? 'Indexing…' : 'Choose folder'),
                ),
                if (_indexError != null && _indexedFolder != null)
                  OutlinedButton.icon(
                    onPressed: _indexing ? null : _retryIndex,
                    icon: const Icon(Icons.refresh, size: 17),
                    label: const Text('Retry indexing'),
                  ),
              ],
            ),
          ],
        ),
      );

  Widget _buildSearchCard(double availableWidth) {
    final field = TextField(
      controller: _queryController,
      textInputAction: TextInputAction.search,
      onSubmitted: (_) => _search(),
      onChanged: (value) {
        final query = value.trim();
        if (_hasSearchQuery == query.isNotEmpty &&
            (_failedSearchQuery == null || _failedSearchQuery == query)) {
          return;
        }
        setState(() {
          _hasSearchQuery = query.isNotEmpty;
          if (_failedSearchQuery != null && _failedSearchQuery != query) {
            _failedSearchQuery = null;
            _searchError = null;
          }
        });
      },
      decoration: const InputDecoration(
        labelText: 'Search your indexed content',
        hintText: 'Ask about a file or topic',
        prefixIcon: Icon(Icons.search),
      ),
    );
    final searchButton = FilledButton.icon(
      onPressed:
          _searching || !_embeddingReady || !_hasSearchQuery ? null : _search,
      icon: _searching
          ? const SizedBox(
              width: 15,
              height: 15,
              child: CircularProgressIndicator(strokeWidth: 2),
            )
          : const Icon(Icons.search, size: 18),
      label: Text(_searching ? 'Searching…' : 'Search'),
    );

    return _card(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Text('Search knowledge', style: AppTypography.titleMedium),
          const SizedBox(height: 12),
          if (availableWidth >= 620)
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(child: field),
                const SizedBox(width: 10),
                Padding(
                    padding: const EdgeInsets.only(top: 3),
                    child: searchButton),
              ],
            )
          else ...[
            field,
            const SizedBox(height: 8),
            Align(alignment: Alignment.centerRight, child: searchButton),
          ],
          if (_searchError != null) ...[
            const SizedBox(height: 12),
            _inlineError(_searchError!, onRetry: _retrySearch),
          ],
          if (_results != null) ...[
            const SizedBox(height: 14),
            Text(
              _searchError == null
                  ? 'Results for “$_resultsQuery”'
                  : 'Showing previous results for “$_resultsQuery”',
              style: AppTypography.caption,
            ),
            const SizedBox(height: 8),
            if (_results!.isEmpty)
              const KnowledgeEmptyState(
                title: 'No matching passages',
                message: 'Try different words or index another local folder.',
                icon: Icons.search_off,
              )
            else
              ..._results!.map((result) => KnowledgeResultTile(result: result)),
          ] else if (!_searching && _embeddingReady) ...[
            const SizedBox(height: 8),
            const KnowledgeEmptyState(
              title: 'Ready when you are',
              message: 'Search runs against content you have indexed locally.',
              icon: Icons.manage_search,
            ),
          ],
        ],
      ),
    );
  }

  Future<void> _retryIndex() async {
    final path = _indexedFolder;
    if (path != null) await _indexFolder(path);
  }

  Future<void> _retrySearch() async {
    final failedQuery = _failedSearchQuery;
    if (failedQuery != null && _queryController.text.trim() == failedQuery) {
      await _search();
    }
  }

  Widget _card({required Widget child}) => Container(
        padding: const EdgeInsets.all(16),
        decoration: BoxDecoration(
          color: AppColors.surface,
          borderRadius: BorderRadius.circular(14),
          border: Border.all(color: AppColors.border),
        ),
        child: child,
      );

  Widget _inlineError(String message, {required VoidCallback onRetry}) =>
      Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        decoration: BoxDecoration(
          color: AppColors.danger.withValues(alpha: 0.08),
          borderRadius: BorderRadius.circular(10),
          border: Border.all(color: AppColors.danger.withValues(alpha: 0.28)),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Icon(Icons.error_outline, color: AppColors.danger, size: 18),
            const SizedBox(width: 9),
            Expanded(
                child: SelectableText(message, style: AppTypography.bodySmall)),
            TextButton(onPressed: onRetry, child: const Text('Retry')),
          ],
        ),
      );
}
