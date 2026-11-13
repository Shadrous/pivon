import '../widgets/engine_selection_card.dart';
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:piertanova/data/models/setup_status_model.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';

const _officialSetupPaths = <String, Set<String>>{
  'github.com': {'/ggml-org/llama.cpp/releases'},
  'huggingface.co': {'/nomic-ai/nomic-embed-text-v2-moe-GGUF'},
  'docs.searxng.org': {'/admin/installation.html'},
  'ts.sdk.modelcontextprotocol.io': {'/v2/get-started/first-server'},
};

bool isOfficialSetupLink(Uri uri) =>
    uri.scheme == 'https' &&
    uri.port == 443 &&
    uri.userInfo.isEmpty &&
    uri.query.isEmpty &&
    uri.fragment.isEmpty &&
    (_officialSetupPaths[uri.host]?.contains(uri.path) ?? false);

class SetupScreen extends StatefulWidget {
  final Future<SetupStatusModel> Function() onRefresh;
  final Future<SetupStatusModel> Function(SetupPathSelectionModel paths)
      onSavePaths;
  final void Function(Uri uri) onOpenOfficialLink;
  final Future<List<SetupModelPreset>> Function()? onListModelPresets;
  final Future<SetupModelDownloadStatus> Function(String presetId)?
      onStartModelDownload;
  final Future<SetupModelDownloadStatus> Function(int operationId)?
      onPollModelDownload;
  final Future<SetupModelDownloadStatus> Function(int operationId)?
      onCancelModelDownload;
  final ValueListenable<int>? statusRefreshSignal;

  /// Engine and model selection; omitted in tests that cover only paths.
  final EngineSetupCallbacks? engineCallbacks;
  final SetupStatusModel? initialStatus;
  final Object? initialError;

  const SetupScreen({
    super.key,
    required this.onRefresh,
    required this.onSavePaths,
    required this.onOpenOfficialLink,
    this.onListModelPresets,
    this.onStartModelDownload,
    this.onPollModelDownload,
    this.onCancelModelDownload,
    this.statusRefreshSignal,
    this.engineCallbacks,
    this.initialStatus,
    this.initialError,
  });

  @override
  State<SetupScreen> createState() => _SetupScreenState();
}

class _SetupScreenState extends State<SetupScreen> {
  final _runtimeController = TextEditingController();
  final _modelController = TextEditingController();
  final _embeddingController = TextEditingController();
  SetupStatusModel? _status;
  Object? _error;
  bool _loading = true;
  int _statusRefreshGeneration = 0;
  bool _saving = false;
  List<SetupModelPreset> _modelPresets = const [];
  bool _loadingModelPresets = false;
  Object? _modelPresetError;
  String? _startingPresetId;
  SetupModelDownloadStatus? _downloadStatus;
  Object? _downloadError;
  String? _downloadErrorPresetId;
  bool _pollingDownload = false;
  bool _cancelingDownload = false;
  Timer? _downloadPollTimer;

  bool get _modelDownloadEnabled =>
      widget.onListModelPresets != null &&
      widget.onStartModelDownload != null &&
      widget.onPollModelDownload != null &&
      widget.onCancelModelDownload != null;

  bool get _downloadActive =>
      _startingPresetId != null ||
      (_downloadStatus != null && !_downloadStatus!.phase.isTerminal);

  static final _officialLinks = <(String, Uri)>[
    (
      'llama.cpp Windows releases',
      Uri.parse('https://github.com/ggml-org/llama.cpp/releases')
    ),
    (
      'Nomic CPU embedding model',
      Uri.parse('https://huggingface.co/nomic-ai/nomic-embed-text-v2-moe-GGUF')
    ),
    (
      'SearXNG Windows installation',
      Uri.parse('https://docs.searxng.org/admin/installation.html')
    ),
    (
      'MCP server guide',
      Uri.parse(
          'https://ts.sdk.modelcontextprotocol.io/v2/get-started/first-server')
    ),
  ];

  @override
  void initState() {
    super.initState();
    widget.statusRefreshSignal?.addListener(_onStatusRefreshRequested);
    _status = widget.initialStatus;
    _error = widget.initialError;
    _loading = _status == null && _error == null;
    final initialRefreshRequired = _status == null && _error == null;
    if (_status == null && _error == null) {
      _refresh();
    } else if (_status != null) {
      _setPathControllers(_status!);
    }
    if (!initialRefreshRequired &&
        (widget.statusRefreshSignal?.value ?? 0) > 0) {
      _refresh(showLoading: false, syncPathControllers: false);
    }
    if (_modelDownloadEnabled) _loadModelPresets();
  }

  @override
  void didUpdateWidget(covariant SetupScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.statusRefreshSignal != widget.statusRefreshSignal) {
      oldWidget.statusRefreshSignal?.removeListener(_onStatusRefreshRequested);
      widget.statusRefreshSignal?.addListener(_onStatusRefreshRequested);
      if ((widget.statusRefreshSignal?.value ?? 0) > 0) {
        _onStatusRefreshRequested();
      }
    }
  }

  @override
  void dispose() {
    widget.statusRefreshSignal?.removeListener(_onStatusRefreshRequested);
    _downloadPollTimer?.cancel();
    _runtimeController.dispose();
    _modelController.dispose();
    _embeddingController.dispose();
    super.dispose();
  }

  void _onStatusRefreshRequested() {
    if (!mounted) return;
    unawaited(_refresh(showLoading: false, syncPathControllers: false));
  }

  Future<void> _refresh({
    bool showLoading = true,
    bool syncPathControllers = true,
  }) async {
    final generation = ++_statusRefreshGeneration;
    if (showLoading && mounted) setState(() => _loading = true);
    try {
      final status = await widget.onRefresh();
      if (!mounted || generation != _statusRefreshGeneration) return;
      setState(() {
        _status = status;
        _error = null;
        _loading = false;
        if (syncPathControllers) _setPathControllers(status);
      });
    } catch (error) {
      if (!mounted || generation != _statusRefreshGeneration) return;
      setState(() {
        _error = error;
        _loading = false;
      });
    }
  }

  Future<void> _loadModelPresets() async {
    final load = widget.onListModelPresets;
    if (load == null) return;
    if (mounted) {
      setState(() {
        _loadingModelPresets = true;
        _modelPresetError = null;
      });
    }
    try {
      final presets = await load();
      if (!mounted) return;
      final curated = presets.where(_isCuratedPreset).toList(growable: false);
      setState(() {
        _modelPresets = curated;
        _loadingModelPresets = false;
        _modelPresetError = curated.isEmpty
            ? StateError('No supported preselected models are available.')
            : null;
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _loadingModelPresets = false;
        _modelPresetError = error;
      });
    }
  }

  bool _isCuratedPreset(SetupModelPreset preset) => switch (preset.id) {
        'gemma4_e2b_q4_k_xl' => preset.purpose == SetupModelPurpose.inference,
        'nomic_embed_v2_q4_k_m' =>
          preset.purpose == SetupModelPurpose.embedding,
        _ => false,
      };

  Future<void> _startModelDownload(SetupModelPreset preset) async {
    final start = widget.onStartModelDownload;
    if (start == null || _downloadActive) return;
    setState(() {
      _startingPresetId = preset.id;
      _downloadStatus = null;
      _downloadError = null;
      _downloadErrorPresetId = null;
      _cancelingDownload = false;
    });
    try {
      final status = await start(preset.id);
      if (!mounted) return;
      setState(() => _startingPresetId = null);
      await _acceptDownloadStatus(status, preset.id);
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _startingPresetId = null;
        _downloadError = 'Could not start model download: $error';
        _downloadErrorPresetId = preset.id;
      });
    }
  }

  Future<void> _acceptDownloadStatus(
    SetupModelDownloadStatus status,
    String expectedPresetId, {
    int? expectedOperationId,
  }) async {
    if (!mounted) return;
    if (status.presetId != expectedPresetId ||
        status.operationId < 0 ||
        (expectedOperationId != null &&
            status.operationId != expectedOperationId)) {
      _downloadPollTimer?.cancel();
      setState(() {
        _downloadError = 'The download service returned an invalid operation.';
        _downloadErrorPresetId = expectedPresetId;
        _cancelingDownload = false;
      });
      return;
    }
    final previous = _downloadStatus;
    if (previous != null && previous.operationId == status.operationId) {
      if (previous.phase.isTerminal ||
          _downloadPhaseRank(status.phase) <
              _downloadPhaseRank(previous.phase) ||
          (status.phase == previous.phase &&
              status.receivedBytes < previous.receivedBytes)) {
        return;
      }
    }
    setState(() {
      _downloadStatus = status;
      _downloadError = null;
      _downloadErrorPresetId = null;
      if (status.phase.isTerminal) _cancelingDownload = false;
    });
    if (!status.phase.isTerminal) {
      _scheduleDownloadPoll();
    } else {
      _downloadPollTimer?.cancel();
      if (status.phase == SetupModelDownloadPhase.completed) {
        await _handleCompletedDownload(status);
      }
    }
  }

  int _downloadPhaseRank(SetupModelDownloadPhase phase) => switch (phase) {
        SetupModelDownloadPhase.starting => 0,
        SetupModelDownloadPhase.downloading => 1,
        SetupModelDownloadPhase.verifying => 2,
        SetupModelDownloadPhase.selecting => 3,
        SetupModelDownloadPhase.completed ||
        SetupModelDownloadPhase.canceled ||
        SetupModelDownloadPhase.failed ||
        SetupModelDownloadPhase.unknown =>
          4,
      };

  void _scheduleDownloadPoll() {
    _downloadPollTimer?.cancel();
    _downloadPollTimer = Timer.periodic(
      const Duration(seconds: 1),
      (_) => _pollModelDownload(),
    );
  }

  Future<void> _pollModelDownload() async {
    final status = _downloadStatus;
    final poll = widget.onPollModelDownload;
    if (status == null ||
        poll == null ||
        status.phase.isTerminal ||
        _pollingDownload) {
      return;
    }
    _pollingDownload = true;
    try {
      final updated = await poll(status.operationId);
      if (!mounted ||
          _downloadStatus?.operationId != status.operationId ||
          _downloadStatus!.phase.isTerminal) {
        return;
      }
      await _acceptDownloadStatus(
        updated,
        status.presetId,
        expectedOperationId: status.operationId,
      );
    } catch (error) {
      if (!mounted) return;
      _downloadPollTimer?.cancel();
      setState(() {
        _downloadError = 'Could not check download progress: $error';
        _downloadErrorPresetId = status.presetId;
      });
    } finally {
      _pollingDownload = false;
    }
  }

  Future<void> _retryDownloadStatus() async {
    setState(() => _downloadError = null);
    await _pollModelDownload();
  }

  Future<void> _cancelModelDownload() async {
    final status = _downloadStatus;
    final cancel = widget.onCancelModelDownload;
    if (status == null || cancel == null || status.phase.isTerminal) return;
    _downloadPollTimer?.cancel();
    setState(() {
      _cancelingDownload = true;
      _downloadError = null;
    });
    try {
      final updated = await cancel(status.operationId);
      await _acceptDownloadStatus(
        updated,
        status.presetId,
        expectedOperationId: status.operationId,
      );
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _cancelingDownload = false;
        _downloadError = 'Could not cancel model download: $error';
        _downloadErrorPresetId = status.presetId;
      });
    }
  }

  Future<void> _handleCompletedDownload(
    SetupModelDownloadStatus status,
  ) async {
    final path = status.selectedPath?.trim();
    if (path == null || path.isEmpty) {
      setState(() {
        _downloadError =
            'The download completed without a selected model path.';
        _downloadErrorPresetId = status.presetId;
      });
      return;
    }
    SetupModelPreset? preset;
    for (final candidate in _modelPresets) {
      if (candidate.id == status.presetId) {
        preset = candidate;
        break;
      }
    }
    if (preset == null) {
      setState(() {
        _downloadError = 'The selected model is not in the setup catalog.';
        _downloadErrorPresetId = status.presetId;
      });
      return;
    }
    final selectedPreset = preset;
    setState(() {
      switch (selectedPreset.purpose) {
        case SetupModelPurpose.inference:
          _modelController.text = path;
        case SetupModelPurpose.embedding:
          _embeddingController.text = path;
        case SetupModelPurpose.unknown:
          _downloadError = 'The selected model type is unsupported.';
          _downloadErrorPresetId = status.presetId;
      }
    });
    if (_downloadError != null) return;
    await _refresh(showLoading: false, syncPathControllers: false);
    await _loadModelPresets();
  }

  void _setPathControllers(SetupStatusModel status) {
    _runtimeController.text =
        status.inferenceRuntime.configuredPath ?? _runtimeController.text;
    _modelController.text =
        status.inferenceModel.configuredPath ?? _modelController.text;
    _embeddingController.text =
        status.cpuEmbeddingModel.configuredPath ?? _embeddingController.text;
  }

  void _openOfficialLink(Uri uri) {
    if (!isOfficialSetupLink(uri)) {
      setState(() => _error = 'This setup link is not on the official list.');
      return;
    }
    widget.onOpenOfficialLink(uri);
  }

  Future<void> _savePaths() async {
    final paths = SetupPathSelectionModel(
      inferenceRuntimePath: _runtimeController.text.trim(),
      inferenceModelPath: _modelController.text.trim(),
      cpuEmbeddingModelPath: _embeddingController.text.trim(),
    );
    if (paths.inferenceRuntimePath.isEmpty ||
        paths.inferenceModelPath.isEmpty ||
        paths.cpuEmbeddingModelPath.isEmpty) {
      setState(() => _error = 'Enter all three full file paths before saving.');
      return;
    }
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      final status = await widget.onSavePaths(paths);
      if (!mounted) return;
      setState(() {
        _status = status;
        _saving = false;
        _error = null;
        _setPathControllers(status);
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _saving = false;
        _error = error;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: AppColors.background,
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 960),
            child: _loading && _status == null
                ? const Center(child: CircularProgressIndicator())
                : _error != null && _status == null
                    ? _buildLoadError()
                    : _buildContent(),
          ),
        ),
      ),
    );
  }

  Widget _buildLoadError() => Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            const Text('Setup status is unavailable',
                style: AppTypography.titleLarge),
            const SizedBox(height: 8),
            Text('$_error',
                style: AppTypography.bodyRegular, textAlign: TextAlign.center),
            const SizedBox(height: 16),
            FilledButton(
                onPressed: _refresh, child: const Text('Retry status check')),
          ],
        ),
      );

  Widget _buildContent() {
    final status = _status!;
    return SingleChildScrollView(
      padding: const EdgeInsets.all(24),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text('Set up Piertanova',
              style: AppTypography.titleLarge.copyWith(fontSize: 24)),
          const SizedBox(height: 8),
          const Text(
            'Local chat uses the inference runtime and model. Search, CPU embeddings, and MCP tools are optional and can be configured separately.',
            style: AppTypography.bodyRegular,
          ),
          const SizedBox(height: 12),
          _summaryCard(status),
          if (_error != null) ...[
            const SizedBox(height: 12),
            _errorBanner('$_error'),
          ],
          if (widget.engineCallbacks != null) ...[
            const SizedBox(height: 12),
            EngineSelectionCard(
              callbacks: widget.engineCallbacks!,
              onSaved: (_) => _refresh(showLoading: false),
            ),
          ],
          const SizedBox(height: 12),
          _section('Local inference', [
            _dependencyCard(status.inferenceRuntime),
            _dependencyCard(status.inferenceModel),
          ]),
          _section('Retrieval and optional services', [
            _dependencyCard(status.cpuEmbeddingModel),
            _dependencyCard(status.cpuEmbeddingBackend),
            _dependencyCard(status.searxng),
            _dependencyCard(status.mcpConfig),
            ...status.mcpPrograms.map(_dependencyCard),
          ]),
          if (_modelDownloadEnabled && status.engineKind == 'llama_cpp')
            _section('Preselected model downloads', _modelDownloadWidgets()),
          if (status.engineKind != 'llama_cpp')
            _section('Status', [
              const Text(
                'Models for this engine are chosen in the Engine & models section above.',
                style: AppTypography.bodyRegular,
              ),
              const SizedBox(height: 12),
              OutlinedButton.icon(
                key: const Key('setup_retry'),
                onPressed: _loading ? null : () => _refresh(),
                icon: const Icon(Icons.refresh),
                label: const Text('Retry status check'),
              ),
            ])
          else
            _section('Model file paths', [
              const Text(
                'Enter full file paths. The embedding model can be stored in a different directory; this field displays the full path even though the saved config key has a legacy filename label.',
                style: AppTypography.bodyRegular,
              ),
              const SizedBox(height: 12),
              _pathField('llama-server executable', _runtimeController,
                  key: const Key('setup_runtime_path')),
              _pathField('Inference model file (.gguf)', _modelController,
                  key: const Key('setup_inference_model_path')),
              _pathField(
                  'CPU embedding model full path (.gguf)', _embeddingController,
                  key: const Key('setup_embedding_model_path')),
              const SizedBox(height: 12),
              Wrap(
                spacing: 12,
                runSpacing: 8,
                children: [
                  FilledButton.icon(
                    key: const Key('setup_save_paths'),
                    onPressed: _saving ? null : _savePaths,
                    icon: _saving
                        ? const SizedBox.square(
                            dimension: 16,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.save_outlined),
                    label: Text(_saving ? 'Saving…' : 'Save paths and recheck'),
                  ),
                  OutlinedButton.icon(
                    key: const Key('setup_retry'),
                    onPressed: _loading ? null : () => _refresh(),
                    icon: const Icon(Icons.refresh),
                    label: const Text('Retry status check'),
                  ),
                ],
              ),
            ]),
          _section('Setup resources', [
            const Text(
              'Piertanova targets systems with at least 6 GB VRAM and reserves an active budget of up to 3.5 GB. Model and context choices affect fit. These checks inspect files and local endpoints; they do not load a model or measure performance.',
              style: AppTypography.bodyRegular,
            ),
            const SizedBox(height: 12),
            Wrap(
              spacing: 8,
              runSpacing: 4,
              children: [
                for (final (title, uri) in _officialLinks)
                  TextButton(
                    onPressed: () => _openOfficialLink(uri),
                    child: Text(title),
                  ),
              ],
            ),
          ]),
        ],
      ),
    );
  }

  Widget _summaryCard(SetupStatusModel status) => Card(
        color: AppColors.surfaceElevated,
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Icon(
                      status.localChatReady
                          ? Icons.check_circle
                          : Icons.info_outline,
                      color: status.localChatReady
                          ? AppColors.success
                          : AppColors.warning),
                  const SizedBox(width: 10),
                  Text(
                    status.localChatReady
                        ? 'Local chat is ready'
                        : 'Local chat needs setup',
                    style: AppTypography.titleMedium,
                  ),
                ],
              ),
              const SizedBox(height: 8),
              Text(
                status.ragDependenciesReady
                    ? 'CPU embeddings are ready for retrieval.'
                    : 'Retrieval is unavailable until the CPU embedding model and backend are ready. Local chat can still work.',
                style: AppTypography.bodyRegular,
              ),
              if (status.offlineMode) ...[
                const SizedBox(height: 8),
                const Text(
                    'Offline mode is enabled. Search and network MCP services may be unavailable.',
                    style: AppTypography.bodySmall),
              ],
            ],
          ),
        ),
      );

  Widget _section(String title, List<Widget> children) => Padding(
        padding: const EdgeInsets.only(top: 20),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Text(title, style: AppTypography.titleMedium),
            ),
            Card(
              color: AppColors.surface,
              child: Padding(
                padding: const EdgeInsets.all(16),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: children,
                ),
              ),
            ),
          ],
        ),
      );

  Widget _dependencyCard(SetupDependencyModel dependency) => Padding(
        padding: const EdgeInsets.only(bottom: 12),
        child: Container(
          decoration: BoxDecoration(
            border: Border.all(color: AppColors.border),
            borderRadius: BorderRadius.circular(8),
          ),
          padding: const EdgeInsets.all(12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                crossAxisAlignment: WrapCrossAlignment.center,
                spacing: 8,
                runSpacing: 4,
                children: [
                  Text(dependency.label, style: AppTypography.titleMedium),
                  _stateChip(dependency.state),
                  if (dependency.optional)
                    const Text('Optional', style: AppTypography.caption),
                ],
              ),
              const SizedBox(height: 8),
              Wrap(
                spacing: 12,
                runSpacing: 4,
                children: [
                  _observation(
                    'Configured',
                    dependency.configured ? 'Yes' : 'No',
                    key: Key('setup_observation_${dependency.id}_configured'),
                  ),
                  _observation(
                    'Installed',
                    _boolObservation(dependency.installed,
                        positive: 'Present', negative: 'Missing'),
                    key: Key('setup_observation_${dependency.id}_installed'),
                  ),
                  _observation(
                    'Running',
                    _boolObservation(dependency.running,
                        positive: 'Yes', negative: 'No'),
                    key: Key('setup_observation_${dependency.id}_running'),
                  ),
                  _observation(
                    'Ready',
                    _boolObservation(dependency.ready,
                        positive: 'Yes', negative: 'No'),
                    key: Key('setup_observation_${dependency.id}_ready'),
                  ),
                ],
              ),
              if (dependency.configuredPath case final path?) ...[
                const SizedBox(height: 8),
                SelectableText(path, style: AppTypography.monoSmall),
              ],
              if (dependency.detail case final detail?) ...[
                const SizedBox(height: 6),
                Text(detail, style: AppTypography.bodySmall),
              ],
            ],
          ),
        ),
      );

  List<Widget> _modelDownloadWidgets() {
    if (_loadingModelPresets) {
      return const [
        LinearProgressIndicator(),
        SizedBox(height: 8),
        Text('Loading supported model choices…',
            style: AppTypography.bodySmall),
      ];
    }
    if (_modelPresetError != null) {
      return [
        _errorBanner('Could not load model choices: $_modelPresetError'),
        Align(
          alignment: Alignment.centerLeft,
          child: TextButton.icon(
            key: const Key('setup_retry_model_catalog'),
            onPressed: _loadModelPresets,
            icon: const Icon(Icons.refresh),
            label: const Text('Retry model list'),
          ),
        ),
      ];
    }
    return [
      const Text(
        'Download the curated inference and CPU embedding models. Downloads are checksum-verified before the selected model path is saved.',
        style: AppTypography.bodyRegular,
      ),
      const SizedBox(height: 12),
      for (final preset in _modelPresets) _modelPresetCard(preset),
    ];
  }

  Widget _modelPresetCard(SetupModelPreset preset) {
    final status =
        _downloadStatus?.presetId == preset.id ? _downloadStatus : null;
    final starting = _startingPresetId == preset.id;
    final active = status != null && !status.phase.isTerminal;
    final alreadySelected = preset.selected && preset.installed;
    final actionEnabled = !_downloadActive && !starting && !alreadySelected;
    final actionLabel = alreadySelected
        ? 'Selected'
        : preset.selected
            ? 'Download selected model'
            : preset.installedPath != null
                ? 'Verify and select'
                : 'Download and select';

    return Container(
      key: Key('setup_model_preset_${preset.id}'),
      margin: const EdgeInsets.only(bottom: 12),
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        border: Border.all(color: AppColors.border),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 8,
            runSpacing: 4,
            children: [
              Text(preset.label, style: AppTypography.titleMedium),
              _stateChip(preset.installed
                  ? SetupDependencyState.installed
                  : SetupDependencyState.missing),
              if (preset.selected)
                Text('Selected',
                    style: AppTypography.caption
                        .copyWith(color: AppColors.success)),
              Text('~${_formatBytes(preset.expectedBytes)}',
                  style: AppTypography.caption),
            ],
          ),
          const SizedBox(height: 6),
          Text(preset.filename, style: AppTypography.monoSmall),
          if (preset.installedPath case final path?) ...[
            const SizedBox(height: 6),
            SelectableText('Existing file: $path',
                style: AppTypography.bodySmall),
          ],
          if (preset.selectedPath case final path?) ...[
            const SizedBox(height: 6),
            SelectableText('Configured path: $path',
                style: AppTypography.bodySmall),
          ],
          if (status != null) ...[
            const SizedBox(height: 10),
            _downloadStatusView(status),
          ],
          if (starting) ...[
            const SizedBox(height: 10),
            const LinearProgressIndicator(),
            const SizedBox(height: 6),
            const Text('Starting model download…',
                style: AppTypography.bodySmall),
          ],
          if (_downloadError != null &&
              _downloadErrorPresetId == preset.id) ...[
            const SizedBox(height: 8),
            _errorBanner('$_downloadError'),
            if (status != null && !status.phase.isTerminal)
              Align(
                alignment: Alignment.centerLeft,
                child: TextButton(
                  key: const Key('setup_retry_download_status'),
                  onPressed: _retryDownloadStatus,
                  child: const Text('Retry progress check'),
                ),
              ),
          ],
          const SizedBox(height: 10),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              FilledButton.icon(
                key: Key('setup_download_${preset.id}'),
                onPressed:
                    actionEnabled ? () => _startModelDownload(preset) : null,
                icon: starting
                    ? const SizedBox.square(
                        dimension: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.download_outlined),
                label: Text(starting ? 'Starting…' : actionLabel),
              ),
              if (active)
                OutlinedButton.icon(
                  key: const Key('setup_cancel_download'),
                  onPressed: _cancelingDownload ? null : _cancelModelDownload,
                  icon: _cancelingDownload
                      ? const SizedBox.square(
                          dimension: 16,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Icon(Icons.close),
                  label: Text(
                      _cancelingDownload ? 'Canceling…' : 'Cancel download'),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _downloadStatusView(SetupModelDownloadStatus status) {
    final isDownloading = status.phase == SetupModelDownloadPhase.downloading;
    final total = status.totalBytes;
    final progress = isDownloading && total != null && total > 0
        ? (status.receivedBytes / total).clamp(0.0, 1.0)
        : null;
    final text = switch (status.phase) {
      SetupModelDownloadPhase.starting => 'Preparing download…',
      SetupModelDownloadPhase.downloading => total != null && total > 0
          ? 'Downloaded ${_formatBytes(status.receivedBytes)} of ${_formatBytes(total)}'
          : 'Downloaded ${_formatBytes(status.receivedBytes)}; total size unknown',
      SetupModelDownloadPhase.verifying => 'Verifying downloaded file…',
      SetupModelDownloadPhase.selecting => 'Saving selected model path…',
      SetupModelDownloadPhase.completed => 'Verified and selected.',
      SetupModelDownloadPhase.canceled => 'Download canceled.',
      SetupModelDownloadPhase.failed =>
        'Download failed${status.detail == null ? '.' : ': ${status.detail}'}',
      SetupModelDownloadPhase.unknown => 'Download state is unsupported.',
    };
    final failed = status.phase == SetupModelDownloadPhase.failed ||
        status.phase == SetupModelDownloadPhase.unknown;
    final canceled = status.phase == SetupModelDownloadPhase.canceled;
    final color = failed
        ? AppColors.danger
        : canceled
            ? AppColors.warning
            : status.phase == SetupModelDownloadPhase.completed
                ? AppColors.success
                : AppColors.textSecondary;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!status.phase.isTerminal || progress != null)
          LinearProgressIndicator(value: progress),
        if (!status.phase.isTerminal || progress != null)
          const SizedBox(height: 6),
        Text(text, style: AppTypography.bodySmall.copyWith(color: color)),
        if (status.phase == SetupModelDownloadPhase.completed)
          if (status.selectedPath case final path?) ...[
            const SizedBox(height: 4),
            SelectableText('Selected path: $path',
                style: AppTypography.monoSmall),
          ],
      ],
    );
  }

  String _formatBytes(int bytes) {
    if (bytes < 1024) return '$bytes B';
    const units = ['KB', 'MB', 'GB', 'TB'];
    var value = bytes / 1024;
    var unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit++;
    }
    final precision = value >= 10 || value == value.roundToDouble() ? 0 : 1;
    return '${value.toStringAsFixed(precision)} ${units[unit]}';
  }

  Widget _stateChip(SetupDependencyState state) {
    final color = switch (state) {
      SetupDependencyState.ready ||
      SetupDependencyState.installed =>
        AppColors.success,
      SetupDependencyState.failed ||
      SetupDependencyState.missing =>
        AppColors.danger,
      SetupDependencyState.starting ||
      SetupDependencyState.blockedOffline =>
        AppColors.warning,
      _ => AppColors.textMuted,
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: color.withValues(alpha: 0.12),
        borderRadius: BorderRadius.circular(20),
      ),
      child: Text(_stateLabel(state),
          style: AppTypography.caption.copyWith(color: color)),
    );
  }

  Widget _observation(String label, String value, {required Key key}) =>
      Semantics(
        key: key,
        label: '$label: $value',
        child: ExcludeSemantics(
          child: Text.rich(
            TextSpan(
              style: AppTypography.bodySmall,
              children: [
                TextSpan(
                    text: '$label: ',
                    style: const TextStyle(color: AppColors.textMuted)),
                TextSpan(
                    text: value,
                    style: const TextStyle(color: AppColors.textSecondary)),
              ],
            ),
          ),
        ),
      );

  String _boolObservation(bool? value,
          {required String positive, required String negative}) =>
      switch (value) {
        true => positive,
        false => negative,
        null => 'Unknown',
      };

  Widget _pathField(String label, TextEditingController controller,
          {required Key key}) =>
      Padding(
        padding: const EdgeInsets.only(bottom: 10),
        child: TextField(
          key: key,
          controller: controller,
          decoration: InputDecoration(
            labelText: label,
            hintText: r'C:\path\to\file',
            border: const OutlineInputBorder(),
          ),
          style: AppTypography.mono,
        ),
      );

  Widget _errorBanner(String message) => Container(
        key: const Key('setup_error'),
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: AppColors.danger.withValues(alpha: 0.12),
          border: Border.all(color: AppColors.danger.withValues(alpha: 0.45)),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Text(message, style: AppTypography.bodyRegular),
      );

  String _stateLabel(SetupDependencyState state) => switch (state) {
        SetupDependencyState.notConfigured => 'Not configured',
        SetupDependencyState.missing => 'Missing',
        SetupDependencyState.installed => 'Installed',
        SetupDependencyState.stopped => 'Stopped',
        SetupDependencyState.starting => 'Starting',
        SetupDependencyState.running => 'Running',
        SetupDependencyState.ready => 'Ready',
        SetupDependencyState.failed => 'Failed',
        SetupDependencyState.blockedOffline => 'Blocked offline',
        SetupDependencyState.unknown => 'Unknown',
      };
}
