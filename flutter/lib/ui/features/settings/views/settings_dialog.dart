import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/repositories/settings_repository.dart';
import 'package:piertanova/data/services/hotkey_service.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/safe_slider.dart';
import 'package:piertanova/ui/features/settings/widgets/data_privacy_settings.dart';
import 'package:piertanova/ui/features/settings/widgets/debug_settings.dart';
import 'package:piertanova/ui/features/settings/widgets/trust_graph_settings.dart';

class _CapturedResult<T> {
  final T? value;
  final Object? error;

  const _CapturedResult({this.value, this.error});
}

Future<_CapturedResult<T>> _capture<T>(FutureOr<T> Function() operation) async {
  try {
    return _CapturedResult<T>(value: await operation());
  } catch (error) {
    return _CapturedResult<T>(error: error);
  }
}

/// Rust-backed scheduled-task operations used by the task presentation.
///
/// The default implementation below is the production bridge adapter. The
/// narrow seam keeps widget tests on the same action boundary without adding
/// demo data or a second task store.
abstract interface class ScheduledTaskActions {
  Future<List<ScheduledTaskModel>> listScheduledTasks();

  Future<bool> cancelScheduledTask(String taskId);

  Future<bool> setScheduledTaskEnabled(String taskId, bool enabled);
}

class RustScheduledTaskActions implements ScheduledTaskActions {
  final RustBridgeService _bridge;

  RustScheduledTaskActions({RustBridgeService? bridge})
      : _bridge = bridge ?? RustBridgeService();

  @override
  Future<List<ScheduledTaskModel>> listScheduledTasks() =>
      _bridge.listScheduledTasks();

  @override
  Future<bool> cancelScheduledTask(String taskId) =>
      _bridge.cancelScheduledTask(taskId);

  @override
  Future<bool> setScheduledTaskEnabled(String taskId, bool enabled) =>
      _bridge.setScheduledTaskEnabled(taskId, enabled);
}

/// Layered Settings Dialog with General, Hardware, Daemon & Sleep, Advanced, and Experimental tabs.
class SettingsDialog extends StatefulWidget {
  final PiertanovaConfig config;
  final HardwareProfile hardwareProfile;
  final Future<void> Function(PiertanovaConfig) onSave;
  final VoidCallback? onClose;
  final bool isOverlay;
  final ScheduledTaskActions? taskActions;
  final SettingsRepository? settingsRepository;
  final HotkeyService? hotkeyService;
  final Widget? setupTab;

  const SettingsDialog({
    super.key,
    required this.config,
    required this.hardwareProfile,
    required this.onSave,
    this.onClose,
    this.isOverlay = false,
    this.taskActions,
    this.settingsRepository,
    this.hotkeyService,
    this.setupTab,
  });

  @override
  State<SettingsDialog> createState() => _SettingsDialogState();
}

class _SettingsDialogState extends State<SettingsDialog>
    with SingleTickerProviderStateMixin {
  late TabController _tabController;
  late PiertanovaConfig _draftConfig;
  late PiertanovaConfig _savedConfig;
  late SettingsRepository _settingsRepository;
  HotkeyService? _hotkeyService;
  late HardwareProfile _hardwareProfile;
  List<String> _availableModels = [];
  String? _modelScanError;
  VramSnapshotModel _vramSnapshot = const VramSnapshotModel();
  RuntimeConfigStatusModel? _runtimeConfigStatus;
  String? _runtimeConfigError;
  List<ScheduledTaskModel> _scheduledTasks = [];
  bool _isSleeping = false;
  bool _isModelLoaded = false;
  bool _systemStatusAvailable = false;
  String? _systemStatusError;
  bool? _registeredAutostart;
  String? _autostartStatusError;
  String _lifecycleState = 'unavailable';
  String? _storageError;
  String? _lastTransitionStatus;
  late final ScheduledTaskActions _taskActions;
  String? _taskLoadError;
  Timer? _vramRefreshTimer;
  late final TextEditingController _systemPromptController;
  late final TextEditingController _summonHotkeyController;
  late final TextEditingController _dockHotkeyController;
  int _statusRequestGeneration = 0;
  int _modelRequestGeneration = 0;
  int _taskRequestGeneration = 0;
  bool _isSaving = false;
  bool _isTransitionPending = false;
  bool _isRetryingHotkey = false;
  bool _lastTransitionFailed = false;
  String? _saveError;
  String? _hotkeyRetryError;
  bool _externalConfigChanged = false;
  String? _hardwareStatusError;
  bool _isRefreshingHardware = false;

  @override
  void initState() {
    super.initState();
    _tabController =
        TabController(length: widget.setupTab == null ? 8 : 9, vsync: this);
    _draftConfig = widget.config;
    _savedConfig = widget.config;
    _settingsRepository = widget.settingsRepository ?? SettingsRepository();
    _hotkeyService = widget.hotkeyService;
    _hotkeyService?.addListener(_handleHotkeyChanged);
    _hardwareProfile = widget.hardwareProfile;
    _taskActions = widget.taskActions ?? RustScheduledTaskActions();
    _systemPromptController =
        TextEditingController(text: _draftConfig.systemPrompt);
    _summonHotkeyController =
        TextEditingController(text: _draftConfig.hotkeySummon);
    _dockHotkeyController =
        TextEditingController(text: _draftConfig.hotkeyDock);
    _loadModels();
    _refreshVramSnapshot();
    _vramRefreshTimer = Timer.periodic(
      const Duration(seconds: 2),
      (_) => _refreshVramSnapshot(),
    );
    _loadScheduledTasks();
  }

  @override
  void didUpdateWidget(covariant SettingsDialog oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.hotkeyService != widget.hotkeyService) {
      _hotkeyService?.removeListener(_handleHotkeyChanged);
      _hotkeyService = widget.hotkeyService;
      _hotkeyService?.addListener(_handleHotkeyChanged);
    }
    if (!_configsEqual(oldWidget.config, widget.config)) {
      final hadDraftChanges = !_configsEqual(_draftConfig, _savedConfig);
      final nextDraft = hadDraftChanges
          ? _mergeDraftChanges(_savedConfig, _draftConfig, widget.config)
          : widget.config;
      _savedConfig = widget.config;
      _draftConfig = nextDraft;
      _externalConfigChanged = hadDraftChanges;
      _syncTextControllers(nextDraft);
    }
    if (oldWidget.hardwareProfile != widget.hardwareProfile) {
      _hardwareProfile = widget.hardwareProfile;
    }
  }

  static bool _configsEqual(PiertanovaConfig left, PiertanovaConfig right) =>
      jsonEncode(left.toJson()) == jsonEncode(right.toJson());

  static PiertanovaConfig _mergeDraftChanges(
    PiertanovaConfig baseline,
    PiertanovaConfig draft,
    PiertanovaConfig latest,
  ) {
    final baselineJson = baseline.toJson();
    final draftJson = draft.toJson();
    final mergedJson = latest.toJson();
    for (final entry in baselineJson.entries) {
      final baselineValue = entry.value;
      final draftValue = draftJson[entry.key];
      if (baselineValue is Map && draftValue is Map) {
        final mergedNested =
            Map<String, dynamic>.from(mergedJson[entry.key] as Map);
        for (final nestedEntry in baselineValue.entries) {
          if (draftValue[nestedEntry.key] != nestedEntry.value) {
            mergedNested[nestedEntry.key as String] =
                draftValue[nestedEntry.key];
          }
        }
        mergedJson[entry.key] = mergedNested;
      } else if (draftValue != baselineValue) {
        mergedJson[entry.key] = draftValue;
      }
    }
    return PiertanovaConfig.fromJson(mergedJson);
  }

  void _handleHotkeyChanged() {
    if (mounted) setState(() {});
  }

  void _syncTextControllers(PiertanovaConfig config) {
    _systemPromptController.value = TextEditingValue(
      text: config.systemPrompt,
      selection: TextSelection.collapsed(offset: config.systemPrompt.length),
    );
    _summonHotkeyController.value = TextEditingValue(
      text: config.hotkeySummon,
      selection: TextSelection.collapsed(offset: config.hotkeySummon.length),
    );
    _dockHotkeyController.value = TextEditingValue(
      text: config.hotkeyDock,
      selection: TextSelection.collapsed(offset: config.hotkeyDock.length),
    );
  }

  Future<void> _saveSettings() async {
    if (_isSaving) return;
    PiertanovaConfig? submittedConfig;
    setState(() {
      _isSaving = true;
      _saveError = null;
    });
    try {
      final latestSavedConfig = _settingsRepository.getConfig();
      final candidate = _mergeDraftChanges(
        _savedConfig,
        _draftConfig,
        latestSavedConfig,
      );
      submittedConfig = candidate;
      if (!_configsEqual(_savedConfig, latestSavedConfig)) {
        setState(() {
          _savedConfig = latestSavedConfig;
          _draftConfig = candidate;
          _externalConfigChanged = true;
        });
        _syncTextControllers(candidate);
      }
      await widget.onSave(candidate);
      if (!mounted) return;
      _savedConfig = candidate;
      _draftConfig = candidate;
      _externalConfigChanged = false;
      _dismiss();
    } catch (error) {
      var valuesArePersisted = false;
      PiertanovaConfig? persisted;
      try {
        persisted = _settingsRepository.getConfig();
        valuesArePersisted = submittedConfig != null &&
            _configsEqual(persisted, submittedConfig);
      } catch (_) {
        // Keep the save error authoritative when a Rust readback also fails.
      }
      if (!mounted) return;
      setState(() {
        if (valuesArePersisted &&
            persisted != null &&
            submittedConfig != null) {
          _savedConfig = persisted;
          _draftConfig = submittedConfig;
          _externalConfigChanged = false;
          _saveError =
              'Configuration values were saved, but another apply step failed: $error. Check the active status below; your settings remain open.';
        } else {
          _saveError = 'Could not save settings: $error';
        }
      });
      if (valuesArePersisted) await _refreshVramSnapshot();
    } finally {
      if (mounted) setState(() => _isSaving = false);
    }
  }

  Future<void> _retrySavedSummon() async {
    if (_isRetryingHotkey) return;
    setState(() {
      _isRetryingHotkey = true;
      _hotkeyRetryError = null;
    });
    try {
      if (_hotkeyService == null) {
        throw StateError('Global hotkey service is unavailable.');
      }
      await _hotkeyService!.retrySavedSummon();
    } catch (error) {
      if (mounted) setState(() => _hotkeyRetryError = '$error');
    } finally {
      if (mounted) setState(() => _isRetryingHotkey = false);
    }
  }

  Widget _buildRuntimeApplyStatus() {
    final status = _runtimeConfigStatus;
    if (status == null) {
      return Container(
        padding: const EdgeInsets.all(12),
        decoration: BoxDecoration(
          color: AppColors.background,
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: AppColors.border),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              _runtimeConfigError ?? 'Runtime apply status is loading.',
              style: AppTypography.caption.copyWith(
                color: _runtimeConfigError == null
                    ? AppColors.textMuted
                    : AppColors.warning,
              ),
            ),
            if (_runtimeConfigError != null)
              TextButton.icon(
                onPressed: _refreshVramSnapshot,
                icon: const Icon(Icons.refresh, size: 14),
                label: const Text('Retry status refresh'),
              ),
          ],
        ),
      );
    }

    final differences = <String>[];
    if (status.activeDataDir != status.savedDataDir) {
      differences.add(
          'Data location — active: ${status.activeDataDir}; saved: ${status.savedDataDir}');
    }
    if (status.activeEmbeddingModelFile != status.savedEmbeddingModelFile) {
      differences.add(
          'Embedding model — active: ${status.activeEmbeddingModelFile}; saved: ${status.savedEmbeddingModelFile}');
    }
    if (status.activeChunkSizeChars != status.savedChunkSizeChars ||
        status.activeChunkOverlapChars != status.savedChunkOverlapChars) {
      differences.add(
        'RAG chunking — active: ${status.activeChunkSizeChars}/${status.activeChunkOverlapChars}; saved: ${status.savedChunkSizeChars}/${status.savedChunkOverlapChars} characters',
      );
    }
    if (status.activeInternetEnabled != status.savedInternetEnabled) {
      differences.add(
          'Internet tools — active: ${status.activeInternetEnabled ? "on" : "off"}; saved: ${status.savedInternetEnabled ? "on" : "off"}');
    }
    if (status.activeTrustWeight != status.savedTrustWeight) {
      differences.add(
          'Trust weighting — active: ${status.activeTrustWeight.toStringAsFixed(2)}; saved: ${status.savedTrustWeight.toStringAsFixed(2)}');
    }
    final revisionsDiffer = status.activeRevision != status.savedRevision;
    if (revisionsDiffer) {
      differences.add(
          'Runtime revision — active: ${status.activeRevision}; saved: ${status.savedRevision}');
    }
    final savedAutostartEnabled =
        _savedConfig.daemon.autostartOnBoot || _savedConfig.startWithWindows;
    if (_registeredAutostart != null &&
        _registeredAutostart != savedAutostartEnabled) {
      differences.add(
          'Windows autostart — registered: ${_registeredAutostart! ? "on" : "off"}; saved: ${savedAutostartEnabled ? "on" : "off"}');
    }

    final hasUnsavedDraft = !_configsEqual(_draftConfig, _savedConfig);
    final isPending =
        status.restartRequired || status.replacementPending || revisionsDiffer;
    final heading = hasUnsavedDraft
        ? 'Unsaved settings draft. Runtime status below describes persisted values.'
        : status.restartRequired
            ? 'Restart required to activate the saved data location.'
            : status.replacementPending
                ? 'Runtime settings are saved and waiting for ongoing work to finish.'
                : revisionsDiffer
                    ? 'Saved runtime settings are pending activation.'
                    : 'Saved runtime settings are active.';
    return Container(
      padding: const EdgeInsets.all(12),
      decoration: BoxDecoration(
        color: AppColors.background,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(
          color: isPending ? AppColors.warning : AppColors.border,
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            heading,
            style: AppTypography.caption.copyWith(
              color: isPending ? AppColors.warning : AppColors.textSecondary,
              fontWeight: FontWeight.bold,
            ),
          ),
          for (final difference in differences)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(difference, style: AppTypography.monoSmall),
            ),
          if (status.pendingReason != null &&
              (status.restartRequired || status.replacementPending))
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(status.pendingReason!,
                  style: AppTypography.caption
                      .copyWith(color: AppColors.textMuted)),
            ),
          if (_autostartStatusError != null)
            Row(
              children: [
                Expanded(
                  child: Text(
                    _autostartStatusError!,
                    style: AppTypography.caption
                        .copyWith(color: AppColors.warning),
                  ),
                ),
                TextButton.icon(
                  onPressed: _refreshVramSnapshot,
                  icon: const Icon(Icons.refresh, size: 14),
                  label: const Text('Retry'),
                ),
              ],
            ),
        ],
      ),
    );
  }

  Future<void> _loadModels() async {
    final generation = ++_modelRequestGeneration;
    try {
      final models = await RustBridgeService().scanAvailableModels();
      if (mounted && generation == _modelRequestGeneration) {
        setState(() {
          _availableModels = models;
          _modelScanError = null;
        });
      }
    } catch (error) {
      if (mounted && generation == _modelRequestGeneration) {
        setState(() {
          _availableModels = [];
          _modelScanError = 'Could not scan the model folder: $error';
        });
      }
    }
  }

  Future<void> _loadScheduledTasks() async {
    final generation = ++_taskRequestGeneration;
    try {
      final tasks = await _taskActions.listScheduledTasks();
      if (mounted && generation == _taskRequestGeneration) {
        setState(() {
          _scheduledTasks = tasks;
          _taskLoadError = null;
        });
      }
    } catch (error) {
      if (mounted && generation == _taskRequestGeneration) {
        setState(() {
          _taskLoadError = 'Could not load scheduled tasks: $error';
        });
      }
    }
  }

  Future<void> _refreshVramSnapshot() async {
    final generation = ++_statusRequestGeneration;
    String? statusError;
    String? snapshotError;
    String? autostartError;
    RuntimeConfigStatusModel? runtimeConfig;
    String? runtimeConfigError;

    final results = await Future.wait<dynamic>([
      _capture<SystemStatus>(_settingsRepository.getSystemStatus),
      _capture<VramSnapshotModel>(_settingsRepository.getVramSnapshot),
      _capture<bool>(_settingsRepository.isAutostartEnabled),
    ]);
    final statusResult = results[0] as _CapturedResult<SystemStatus>;
    final snapshotResult = results[1] as _CapturedResult<VramSnapshotModel>;
    final autostartResult = results[2] as _CapturedResult<bool>;
    final status = statusResult.value;
    final snapshot = snapshotResult.value;
    final registeredAutostart = autostartResult.value;
    if (statusResult.error != null) {
      statusError = 'Runtime status unavailable: ${statusResult.error}';
    }
    if (snapshotResult.error != null) {
      snapshotError = 'GPU VRAM telemetry unavailable: ${snapshotResult.error}';
    }
    if (autostartResult.error != null) {
      autostartError =
          'Windows autostart status unavailable: ${autostartResult.error}';
    }
    try {
      runtimeConfig = _settingsRepository.getRuntimeConfigStatus();
    } catch (error) {
      runtimeConfigError = 'Runtime apply status unavailable: $error';
    }

    if (!mounted || generation != _statusRequestGeneration) return;
    setState(() {
      _systemStatusAvailable = status != null;
      _systemStatusError = statusError;
      _registeredAutostart = registeredAutostart;
      _autostartStatusError = autostartError;
      _vramSnapshot = snapshotError == null && snapshot != null
          ? snapshot
          : VramSnapshotModel(
              available: false,
              errorMessage: snapshotError ?? 'GPU VRAM telemetry unavailable.',
            );
      _runtimeConfigStatus = runtimeConfig;
      _runtimeConfigError = runtimeConfigError;
      _isSleeping = status?.isSleeping ?? false;
      _isModelLoaded = status?.isModelLoaded ?? false;
      _lifecycleState = status?.lifecycleState ?? 'unavailable';
      _storageError = status?.storageError;
    });
  }

  Future<void> _refreshHardwareProfile() async {
    if (_isRefreshingHardware) return;
    setState(() {
      _isRefreshingHardware = true;
      _hardwareStatusError = null;
    });
    try {
      final profile = await _settingsRepository.getHardwareProfile();
      if (mounted) {
        setState(() {
          _hardwareProfile = profile;
          _hardwareStatusError = profile.telemetryAvailable
              ? null
              : 'GPU telemetry is still unavailable. Check the configured GPU driver and retry.';
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _hardwareStatusError = 'Could not refresh GPU status: $error';
        });
      }
    } finally {
      if (mounted) setState(() => _isRefreshingHardware = false);
    }
  }

  Future<void> _sleepNow() async {
    if (_isTransitionPending || !_systemStatusAvailable) return;
    setState(() => _isTransitionPending = true);
    try {
      final ms = await RustBridgeService().triggerSleep();
      await _refreshVramSnapshot();
      if (mounted) {
        setState(() {
          _lastTransitionFailed = false;
          _lastTransitionStatus = !_systemStatusAvailable
              ? 'Unload completed in $ms ms; current model state is unavailable. Refresh status to confirm.'
              : _isSleeping
                  ? 'Model unloaded in $ms ms (VRAM state is sampled separately)'
                  : 'Unload completed, but the engine is still active';
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _lastTransitionFailed = true;
          _lastTransitionStatus = 'Unload failed: $error';
        });
      }
    } finally {
      if (mounted) setState(() => _isTransitionPending = false);
    }
  }

  Future<void> _wakeNow() async {
    if (_isTransitionPending || !_systemStatusAvailable) return;
    setState(() => _isTransitionPending = true);
    try {
      final ms = await RustBridgeService().triggerWake();
      await _refreshVramSnapshot();
      if (mounted) {
        setState(() {
          _lastTransitionFailed = false;
          _lastTransitionStatus = !_systemStatusAvailable
              ? 'Load completed in $ms ms; current model state is unavailable. Refresh status to confirm.'
              : _isModelLoaded
                  ? 'Model resumed in $ms ms (ready for inference)'
                  : 'Load completed, but the engine is not active';
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _lastTransitionFailed = true;
          _lastTransitionStatus = 'Load failed: $error';
        });
      }
    } finally {
      if (mounted) setState(() => _isTransitionPending = false);
    }
  }

  @override
  void dispose() {
    _vramRefreshTimer?.cancel();
    _statusRequestGeneration++;
    _modelRequestGeneration++;
    _taskRequestGeneration++;
    _hotkeyService?.removeListener(_handleHotkeyChanged);
    _systemPromptController.dispose();
    _summonHotkeyController.dispose();
    _dockHotkeyController.dispose();
    _tabController.dispose();
    super.dispose();
  }

  void _dismiss() {
    if (widget.onClose != null) {
      widget.onClose!();
    } else {
      Navigator.of(context).pop();
    }
  }

  @override
  Widget build(BuildContext context) {
    final runtimeBadgeColor = !_systemStatusAvailable
        ? AppColors.warning
        : _isSleeping
            ? AppColors.warning
            : AppColors.success;
    final runtimeBadgeText = !_systemStatusAvailable
        ? 'MODEL STATE UNAVAILABLE'
        : _isSleeping
            ? 'UNLOADED (VRAM SAMPLED SEPARATELY)'
            : _isModelLoaded
                ? 'MODEL LOADED'
                : 'MODEL STOPPED';
    final bodyContent = Container(
      width: widget.isOverlay ? double.infinity : 720,
      height: widget.isOverlay ? double.infinity : 600,
      padding: const EdgeInsets.all(20),
      decoration: widget.isOverlay
          ? BoxDecoration(
              color: AppColors.surface,
              borderRadius: BorderRadius.circular(12),
              border: Border.all(color: AppColors.border, width: 1.2),
            )
          : null,
      child: Column(
        children: [
          // Title & Tab Bar Header
          GestureDetector(
            behavior: HitTestBehavior.opaque,
            onPanStart: (_) {
              if (widget.isOverlay) {
                RustBridgeService();
                // Allow moving window in overlay mode
                importWindowDrag();
              }
            },
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Row(
                  children: [
                    Text('SETTINGS', style: AppTypography.titleLarge),
                    const SizedBox(width: 12),
                    Container(
                      padding: const EdgeInsets.symmetric(
                          horizontal: 8, vertical: 3),
                      decoration: BoxDecoration(
                        color: runtimeBadgeColor.withValues(alpha: 0.15),
                        borderRadius: BorderRadius.circular(12),
                        border: Border.all(
                          color: runtimeBadgeColor,
                          width: 1,
                        ),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            !_systemStatusAvailable
                                ? Icons.help_outline
                                : _isSleeping
                                    ? Icons.bedtime_outlined
                                    : _isModelLoaded
                                        ? Icons.bolt
                                        : Icons.pause_circle_outline,
                            size: 12,
                            color: runtimeBadgeColor,
                          ),
                          const SizedBox(width: 4),
                          Text(
                            runtimeBadgeText,
                            style: AppTypography.monoSmall.copyWith(
                              fontSize: 10,
                              color: runtimeBadgeColor,
                              fontWeight: FontWeight.bold,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
                IconButton(
                  icon: const Icon(Icons.close, size: 18),
                  onPressed: _isSaving ? null : _dismiss,
                  color: AppColors.textMuted,
                ),
              ],
            ),
          ),
          const SizedBox(height: 8),

          // Tab Bar
          TabBar(
            controller: _tabController,
            indicatorColor: AppColors.primary,
            labelColor: AppColors.primary,
            unselectedLabelColor: AppColors.textMuted,
            labelStyle:
                AppTypography.caption.copyWith(fontWeight: FontWeight.bold),
            isScrollable: true,
            tabs: [
              const Tab(text: 'GENERAL'),
              const Tab(text: 'HARDWARE & MODEL'),
              const Tab(text: 'DAEMON & SLEEP'),
              const Tab(text: 'SEARCH & TRUST'),
              const Tab(text: 'DATA & PRIVACY'),
              const Tab(text: 'ADVANCED'),
              const Tab(text: 'EXPERIMENTAL'),
              const Tab(text: 'DEBUG'),
              if (widget.setupTab != null) Tab(text: 'SETUP'),
            ],
          ),
          const SizedBox(height: 16),

          // Tab Views
          Expanded(
            child: IgnorePointer(
              ignoring: _isSaving,
              child: TabBarView(
                controller: _tabController,
                children: [
                  _buildGeneralTab(),
                  _buildHardwareTab(),
                  _buildDaemonTab(),
                  const TrustGraphSettingsView(),
                  const DataPrivacySettingsView(),
                  _buildAdvancedTab(),
                  _buildExperimentalTab(),
                  const DebugSettingsView(),
                  if (widget.setupTab case final setupTab?) setupTab,
                ],
              ),
            ),
          ),

          // Footer Actions
          const SizedBox(height: 16),
          const Divider(color: AppColors.divider),
          const SizedBox(height: 8),
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              TextButton(
                onPressed: _isSaving ? null : _dismiss,
                child: const Text('Cancel',
                    style: TextStyle(color: AppColors.textMuted)),
              ),
              const SizedBox(width: 12),
              ElevatedButton(
                onPressed: _isSaving ? null : _saveSettings,
                style: ElevatedButton.styleFrom(
                  backgroundColor: AppColors.primary,
                  foregroundColor: AppColors.background,
                  padding:
                      const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
                  shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(8)),
                ),
                child: _isSaving
                    ? const SizedBox(
                        width: 16,
                        height: 16,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Text('Save & Apply',
                        style: TextStyle(fontWeight: FontWeight.bold)),
              ),
            ],
          ),
          if (_saveError != null)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Align(
                alignment: Alignment.centerLeft,
                child: Text(
                  _saveError!,
                  style: AppTypography.caption.copyWith(
                    color: AppColors.danger,
                  ),
                ),
              ),
            ),
        ],
      ),
    );

    if (widget.isOverlay) {
      return bodyContent;
    }

    return Dialog(
      backgroundColor: AppColors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: const BorderSide(color: AppColors.border, width: 1.2),
      ),
      child: bodyContent,
    );
  }

  void importWindowDrag() {
    // WindowService drag
    WindowService().startDrag();
  }

  // 1. General Tab
  Widget _buildGeneralTab() {
    return ListView(
      children: [
        if (_externalConfigChanged)
          Container(
            padding: const EdgeInsets.all(10),
            margin: const EdgeInsets.only(bottom: 12),
            decoration: BoxDecoration(
              color: AppColors.warning.withValues(alpha: 0.12),
              borderRadius: BorderRadius.circular(8),
              border: Border.all(color: AppColors.warning),
            ),
            child: const Text(
              'Settings changed elsewhere. Your edited values are kept, and untouched values were refreshed from the latest saved configuration.',
              style: AppTypography.caption,
            ),
          ),
        _buildRuntimeApplyStatus(),
        const SizedBox(height: 12),
        SwitchListTile(
          title: const Text('Start with Windows',
              style: AppTypography.bodyRegular),
          subtitle: Text(
            _registeredAutostart == null
                ? 'Saved preference: ${_savedConfig.startWithWindows || _savedConfig.daemon.autostartOnBoot ? "on" : "off"}; Windows registration is unavailable.'
                : 'Saved preference: ${_savedConfig.startWithWindows || _savedConfig.daemon.autostartOnBoot ? "on" : "off"}; Windows registration: ${_registeredAutostart! ? "on" : "off"}.',
            style: AppTypography.caption,
          ),
          value: _draftConfig.daemon.autostartOnBoot ||
              _draftConfig.startWithWindows,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(
                startWithWindows: val,
                daemon: _draftConfig.daemon.copyWith(autostartOnBoot: val),
              );
            });
          },
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16),
          child: Row(
            children: [
              const Expanded(
                child:
                    Text('Reasoning depth', style: AppTypography.bodyRegular),
              ),
              DropdownButton<int>(
                key: const ValueKey('thinking-level-dropdown'),
                value: _draftConfig.thinkingLevel < 1
                    ? 1
                    : (_draftConfig.thinkingLevel > 3
                        ? 3
                        : _draftConfig.thinkingLevel),
                dropdownColor: AppColors.surfaceElevated,
                style: AppTypography.caption.copyWith(
                    color: AppColors.textPrimary, fontWeight: FontWeight.bold),
                items: const [
                  DropdownMenuItem(value: 1, child: Text('Quick')),
                  DropdownMenuItem(value: 2, child: Text('Balanced')),
                  DropdownMenuItem(value: 3, child: Text('Deep')),
                ],
                onChanged: (value) {
                  if (value != null) {
                    setState(() {
                      _draftConfig =
                          _draftConfig.copyWith(thinkingLevel: value);
                    });
                  }
                },
              ),
            ],
          ),
        ),
        const SizedBox(height: 10),
        ListTile(
          title: const Text('Sidebar Auto-Latch Position',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
              'When sending a prompt in Bar mode, smoothly latch the companion to your screen edge',
              style: AppTypography.caption),
          trailing: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10),
            decoration: BoxDecoration(
              color: AppColors.background,
              borderRadius: BorderRadius.circular(6),
              border: Border.all(color: AppColors.border),
            ),
            child: DropdownButtonHideUnderline(
              child: DropdownButton<String>(
                value: _draftConfig.latchPosition,
                dropdownColor: AppColors.surfaceElevated,
                style: AppTypography.caption.copyWith(
                    color: AppColors.textPrimary, fontWeight: FontWeight.bold),
                items: const [
                  DropdownMenuItem(
                      value: 'right', child: Text('Right Edge (Default)')),
                  DropdownMenuItem(value: 'left', child: Text('Left Edge')),
                  DropdownMenuItem(
                      value: 'never', child: Text('Never (Centered Floating)')),
                ],
                onChanged: (val) {
                  if (val != null) {
                    setState(() {
                      _draftConfig = _draftConfig.copyWith(latchPosition: val);
                    });
                  }
                },
              ),
            ),
          ),
        ),
        const SizedBox(height: 10),
        SwitchListTile(
          title: const Text('Thinking / Reasoning Mode',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
              'Allow model to plan and ponder before generating code',
              style: AppTypography.caption),
          value: !_draftConfig.disableThinking,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(disableThinking: !val);
            });
          },
        ),
        const SizedBox(height: 10),
        SwitchListTile(
          key: const ValueKey('internet-tools-toggle'),
          title: const Text('Internet / Web Search Tools',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
              'Allow optional public web tools; offline mode also blocks online skills and external MCP/shell execution',
              style: AppTypography.caption),
          value: _draftConfig.internetEnabled,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(internetEnabled: val);
            });
          },
        ),
        const SizedBox(height: 10),
        ListTile(
          leading: const Icon(Icons.verified_user_outlined,
              color: AppColors.success),
          title: const Text('Approval for mutating tools is required',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
              'File changes and commands always wait for your approval.',
              style: AppTypography.caption),
        ),
      ],
    );
  }

  // 2. Hardware & Model Tab
  Widget _buildHardwareTab() {
    return ListView(
      children: [
        Text('GPU: ${_hardwareProfile.gpuName}',
            style: AppTypography.monoSmall.copyWith(color: AppColors.primary)),
        if (!_hardwareProfile.telemetryAvailable ||
            _hardwareStatusError != null)
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    _hardwareStatusError ??
                        'GPU telemetry is unavailable; context safety cannot be checked.',
                    style: AppTypography.caption
                        .copyWith(color: AppColors.warning),
                  ),
                ),
                TextButton.icon(
                  onPressed:
                      _isRefreshingHardware ? null : _refreshHardwareProfile,
                  icon: _isRefreshingHardware
                      ? const SizedBox(
                          width: 14,
                          height: 14,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        )
                      : const Icon(Icons.refresh, size: 14),
                  label: const Text('Retry'),
                ),
              ],
            ),
          ),
        const SizedBox(height: 16),

        // Model Selector & Directory Opener
        Container(
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: AppColors.background,
            borderRadius: BorderRadius.circular(8),
            border: Border.all(color: AppColors.border),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('SELECTED INFERENCE MODEL (.GGUF)',
                  style: AppTypography.caption.copyWith(
                      fontWeight: FontWeight.bold, color: AppColors.primary)),
              Text(
                'Selected value: ${_draftConfig.modelFile}. Save changes first; a new model is active only after the server loads that saved selection.',
                style: AppTypography.caption
                    .copyWith(fontSize: 10, color: AppColors.textMuted),
              ),
              const SizedBox(height: 10),
              Row(
                children: [
                  Expanded(
                    child: Container(
                      padding: const EdgeInsets.symmetric(horizontal: 10),
                      decoration: BoxDecoration(
                        color: AppColors.surface,
                        borderRadius: BorderRadius.circular(6),
                        border: Border.all(color: AppColors.divider),
                      ),
                      child: DropdownButtonHideUnderline(
                        child: DropdownButton<String>(
                          value: _draftConfig.modelFile,
                          isExpanded: true,
                          dropdownColor: AppColors.surfaceElevated,
                          style: AppTypography.monoSmall.copyWith(
                              color: AppColors.textPrimary, fontSize: 11),
                          items: [
                            if (!_availableModels
                                .contains(_draftConfig.modelFile))
                              DropdownMenuItem<String>(
                                value: _draftConfig.modelFile,
                                child: Text(
                                  '${_draftConfig.modelFile} (not found)',
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                            ..._availableModels.map((m) {
                              return DropdownMenuItem<String>(
                                value: m,
                                child: Text(m,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis),
                              );
                            }),
                          ],
                          onChanged: (val) {
                            if (val != null) {
                              setState(() {
                                _draftConfig =
                                    _draftConfig.copyWith(modelFile: val);
                              });
                            }
                          },
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  IconButton(
                    icon: const Icon(Icons.refresh, size: 16),
                    tooltip: 'Rescan Models Folder',
                    onPressed: _loadModels,
                    color: AppColors.textMuted,
                  ),
                  const SizedBox(width: 4),
                  ElevatedButton.icon(
                    onPressed: () => RustBridgeService().openModelsDirectory(),
                    icon: const Icon(Icons.folder_open, size: 14),
                    label: const Text('Open Folder',
                        style: TextStyle(fontSize: 11)),
                    style: ElevatedButton.styleFrom(
                      backgroundColor: AppColors.surfaceElevated,
                      foregroundColor: AppColors.textPrimary,
                      side: const BorderSide(color: AppColors.divider),
                      padding: const EdgeInsets.symmetric(
                          horizontal: 10, vertical: 12),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              if (_modelScanError != null)
                Text(
                  _modelScanError!,
                  style: AppTypography.caption.copyWith(
                    fontSize: 10,
                    color: AppColors.danger,
                  ),
                ),
              Text(
                'Drop .gguf models directly into data/models/. Multimodal vision projectors (mmproj) can be dropped into data/models/ or data/models/mmproj/.',
                style: AppTypography.caption
                    .copyWith(fontSize: 10, color: AppColors.textMuted),
              ),
            ],
          ),
        ),
        const SizedBox(height: 16),

        SafeSlider(
          value: _draftConfig.contextLength,
          hardwareProfile: _hardwareProfile,
          allowExperimentalOverride: _draftConfig.allowExperimentalOverride,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(contextLength: val);
            });
          },
        ),
        const SizedBox(height: 20),
        Text('Sampling Temperature (${_draftConfig.temperature})',
            style: AppTypography.caption),
        Slider(
          value: _draftConfig.temperature,
          min: 0.0,
          max: 1.2,
          divisions: 12,
          activeColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(temperature: val);
            });
          },
        ),
      ],
    );
  }

  // 3. Daemon & Sleep Tab
  Widget _buildDaemonTab() {
    final telemetryAvailable = _vramSnapshot.available;
    final total = _vramSnapshot.totalMb;
    final modelUsed = _vramSnapshot.llamaServerUsedMb;
    final externalUsed = _vramSnapshot.externalUsedMb;
    final free = _vramSnapshot.freeMb;
    final hasAllocationMetrics = telemetryAvailable &&
        total != null &&
        modelUsed != null &&
        externalUsed != null;

    final modelFraction = hasAllocationMetrics && total > 0
        ? (modelUsed / total).clamp(0.0, 1.0)
        : 0.0;
    final externalFraction = hasAllocationMetrics && total > 0
        ? (externalUsed / total).clamp(0.0, 1.0)
        : 0.0;

    return ListView(
      children: [
        // Live VRAM Meter Card
        Container(
          padding: const EdgeInsets.all(14),
          decoration: BoxDecoration(
            color: AppColors.background,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(color: AppColors.border),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Text(
                    'REAL-TIME GPU VRAM ALLOCATION',
                    style: AppTypography.caption.copyWith(
                      fontWeight: FontWeight.bold,
                      color: AppColors.primary,
                    ),
                  ),
                  IconButton(
                    icon: const Icon(Icons.refresh, size: 14),
                    onPressed: _refreshVramSnapshot,
                    tooltip: 'Poll GPU Memory',
                    color: AppColors.textMuted,
                    padding: EdgeInsets.zero,
                    constraints: const BoxConstraints(),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Text(
                'Lifecycle: ${_systemStatusAvailable ? _lifecycleState : "Unavailable"}',
                style: AppTypography.monoSmall.copyWith(
                  fontSize: 10,
                  color: AppColors.textMuted,
                ),
              ),
              const SizedBox(height: 8),

              if (_storageError != null)
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: Text(
                    'Storage unavailable. Correct the data location and retry: $_storageError',
                    style:
                        AppTypography.caption.copyWith(color: AppColors.danger),
                  ),
                ),

              if (_systemStatusError != null)
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: Row(
                    children: [
                      Expanded(
                        child: Text(
                          _systemStatusError!,
                          style: AppTypography.caption
                              .copyWith(color: AppColors.warning),
                        ),
                      ),
                      TextButton.icon(
                        onPressed: _refreshVramSnapshot,
                        icon: const Icon(Icons.refresh, size: 14),
                        label: const Text('Retry'),
                      ),
                    ],
                  ),
                ),

              if (!telemetryAvailable)
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: Text(
                    _vramSnapshot.errorMessage ??
                        'GPU VRAM telemetry is unavailable.',
                    style: AppTypography.caption
                        .copyWith(color: AppColors.warning),
                  ),
                ),

              // Visual Segmented Bar
              ClipRRect(
                borderRadius: BorderRadius.circular(6),
                child: SizedBox(
                  height: 16,
                  child: Row(
                    children: [
                      if (modelFraction > 0)
                        Expanded(
                          flex: (modelFraction * 1000).toInt(),
                          child: Container(
                            color: AppColors.primary,
                          ),
                        ),
                      if (externalFraction > 0)
                        Expanded(
                          flex: (externalFraction * 1000).toInt(),
                          child: Container(
                            color: AppColors.warning,
                          ),
                        ),
                      Expanded(
                        flex: (((1.0 - modelFraction - externalFraction)
                                    .clamp(0.0, 1.0)) *
                                1000)
                            .toInt(),
                        child: Container(
                          color: AppColors.surfaceElevated,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 10),

              // Legend and Metrics
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  _buildVramMetric(
                    label: 'Model VRAM',
                    value:
                        hasAllocationMetrics ? '$modelUsed MB' : 'Unavailable',
                    color:
                        _isSleeping ? AppColors.textMuted : AppColors.primary,
                  ),
                  _buildVramMetric(
                    label: 'Gaming / Apps',
                    value: hasAllocationMetrics
                        ? '$externalUsed MB'
                        : 'Unavailable',
                    color: AppColors.warning,
                  ),
                  _buildVramMetric(
                    label: 'Free VRAM',
                    value: telemetryAvailable && free != null
                        ? '$free MB'
                        : 'Unavailable',
                    color: AppColors.success,
                  ),
                  _buildVramMetric(
                    label: 'GPU Load',
                    value: telemetryAvailable &&
                            _vramSnapshot.gpuUtilizationPct != null
                        ? '${_vramSnapshot.gpuUtilizationPct}%'
                        : 'Unavailable',
                    color: AppColors.textPrimary,
                  ),
                ],
              ),
            ],
          ),
        ),
        const SizedBox(height: 16),

        // Managed model lifecycle control card
        Container(
          padding: const EdgeInsets.all(14),
          decoration: BoxDecoration(
            color: AppColors.background,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(
              color: _isSleeping
                  ? AppColors.warning.withValues(alpha: 0.5)
                  : AppColors.border,
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          'MODEL LIFECYCLE',
                          style: AppTypography.caption.copyWith(
                            fontWeight: FontWeight.bold,
                            color: AppColors.primary,
                          ),
                        ),
                        const SizedBox(height: 4),
                        Text(
                          !_systemStatusAvailable
                              ? 'Model lifecycle status is unavailable. Refresh status before requesting a load or unload.'
                              : _isSleeping
                                  ? 'Engine is unloaded. The monitor reports system VRAM independently.'
                                  : _isModelLoaded
                                      ? 'Engine is loaded in VRAM. Auto-wakes on new prompts.'
                                      : 'Engine is stopped. It will load on demand or when you press Load Model.',
                          style: AppTypography.caption.copyWith(
                              fontSize: 11,
                              color: !_systemStatusAvailable
                                  ? AppColors.warning
                                  : AppColors.textMuted),
                        ),
                      ],
                    ),
                  ),
                  if (!_systemStatusAvailable)
                    TextButton.icon(
                      onPressed:
                          _isTransitionPending ? null : _refreshVramSnapshot,
                      icon: const Icon(Icons.refresh, size: 14),
                      label: const Text('Refresh status'),
                    )
                  else if (_isSleeping || !_isModelLoaded)
                    ElevatedButton.icon(
                      onPressed: _isTransitionPending ? null : _wakeNow,
                      icon: _isTransitionPending
                          ? const SizedBox(
                              width: 14,
                              height: 14,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : const Icon(Icons.bolt, size: 14),
                      label: Text(_isTransitionPending
                          ? 'Starting…'
                          : _isSleeping
                              ? 'Start Model'
                              : 'Load Model'),
                      style: ElevatedButton.styleFrom(
                        backgroundColor: AppColors.success,
                        foregroundColor: AppColors.background,
                        padding: const EdgeInsets.symmetric(
                            horizontal: 12, vertical: 8),
                      ),
                    )
                  else
                    ElevatedButton.icon(
                      onPressed: _isTransitionPending ? null : _sleepNow,
                      icon: _isTransitionPending
                          ? const SizedBox(
                              width: 14,
                              height: 14,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : const Icon(Icons.bedtime_outlined, size: 14),
                      label: Text(
                          _isTransitionPending ? 'Unloading…' : 'Unload Model'),
                      style: ElevatedButton.styleFrom(
                        backgroundColor: AppColors.surfaceElevated,
                        foregroundColor: AppColors.warning,
                        side: const BorderSide(color: AppColors.warning),
                        padding: const EdgeInsets.symmetric(
                            horizontal: 12, vertical: 8),
                      ),
                    ),
                ],
              ),
              if (_lastTransitionStatus != null) ...[
                const SizedBox(height: 8),
                Text(
                  _lastTransitionStatus!,
                  style: AppTypography.monoSmall.copyWith(
                      fontSize: 10,
                      color: _lastTransitionFailed
                          ? AppColors.danger
                          : AppColors.success),
                ),
              ],
            ],
          ),
        ),
        const SizedBox(height: 16),

        // Watchdog Auto-Sleep Settings
        SwitchListTile(
          title: const Text('Inactivity Auto-Sleep',
              style: AppTypography.bodyRegular),
          subtitle: Text(
            'Automatically free GPU VRAM after ${_draftConfig.daemon.sleepInactivityMinutes} minutes of inactivity',
            style: AppTypography.caption,
          ),
          value: _draftConfig.daemon.autoSleepEnabled,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(
                daemon: _draftConfig.daemon.copyWith(autoSleepEnabled: val),
              );
            });
          },
        ),
        if (_draftConfig.daemon.autoSleepEnabled)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('Inactivity Threshold',
                    style: AppTypography.caption),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 10),
                  decoration: BoxDecoration(
                    color: AppColors.background,
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(color: AppColors.border),
                  ),
                  child: DropdownButtonHideUnderline(
                    child: DropdownButton<int>(
                      value: _draftConfig.daemon.sleepInactivityMinutes,
                      dropdownColor: AppColors.surfaceElevated,
                      style: AppTypography.monoSmall
                          .copyWith(color: AppColors.textPrimary),
                      items: const [
                        DropdownMenuItem(value: 1, child: Text('1 minute')),
                        DropdownMenuItem(value: 3, child: Text('3 minutes')),
                        DropdownMenuItem(
                            value: 5, child: Text('5 minutes (Default)')),
                        DropdownMenuItem(value: 10, child: Text('10 minutes')),
                        DropdownMenuItem(value: 30, child: Text('30 minutes')),
                      ],
                      onChanged: (val) {
                        if (val != null) {
                          setState(() {
                            _draftConfig = _draftConfig.copyWith(
                              daemon: _draftConfig.daemon
                                  .copyWith(sleepInactivityMinutes: val),
                            );
                          });
                        }
                      },
                    ),
                  ),
                ),
              ],
            ),
          ),
        const SizedBox(height: 10),
        SwitchListTile(
          title: const Text('Gaming & Heavy 3D Load Detection',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
            'Automatically unload the model when live GPU telemetry detects heavy external load or gaming.',
            style: AppTypography.caption,
          ),
          value: _draftConfig.daemon.heavyLoadSleepEnabled,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(
                daemon:
                    _draftConfig.daemon.copyWith(heavyLoadSleepEnabled: val),
              );
            });
          },
        ),
        if (_draftConfig.daemon.heavyLoadSleepEnabled)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text('VRAM Busy Task Delay',
                    style: AppTypography.caption),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 10),
                  decoration: BoxDecoration(
                    color: AppColors.background,
                    borderRadius: BorderRadius.circular(6),
                    border: Border.all(color: AppColors.border),
                  ),
                  child: DropdownButtonHideUnderline(
                    child: DropdownButton<int>(
                      value: _draftConfig.daemon.vramRetryDelayMinutes,
                      dropdownColor: AppColors.surfaceElevated,
                      style: AppTypography.monoSmall
                          .copyWith(color: AppColors.textPrimary),
                      items: const [
                        DropdownMenuItem(value: 5, child: Text('5 minutes')),
                        DropdownMenuItem(value: 10, child: Text('10 minutes')),
                        DropdownMenuItem(
                            value: 15, child: Text('15 minutes (Default)')),
                        DropdownMenuItem(value: 30, child: Text('30 minutes')),
                        DropdownMenuItem(value: 60, child: Text('60 minutes')),
                      ],
                      onChanged: (val) {
                        if (val != null) {
                          setState(() {
                            _draftConfig = _draftConfig.copyWith(
                              daemon: _draftConfig.daemon
                                  .copyWith(vramRetryDelayMinutes: val),
                            );
                          });
                        }
                      },
                    ),
                  ),
                ),
              ],
            ),
          ),
        const SizedBox(height: 10),
        SwitchListTile(
          title: const Text('Start Minimized to System Tray',
              style: AppTypography.bodyRegular),
          subtitle: Text(
            'Saved: ${_savedConfig.daemon.startMinimized ? "Minimized" : "Normal window"}; draft: ${_draftConfig.daemon.startMinimized ? "Minimized" : "Normal window"}. Windows does not expose the registered start mode to this status view.',
            style: AppTypography.caption,
          ),
          value: _draftConfig.daemon.startMinimized,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(
                daemon: _draftConfig.daemon.copyWith(startMinimized: val),
              );
            });
          },
        ),
        const SizedBox(height: 16),

        // Scheduled Tasks & Automations Card
        Container(
          padding: const EdgeInsets.all(14),
          decoration: BoxDecoration(
            color: AppColors.background,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(color: AppColors.border),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Row(
                    children: [
                      const Icon(Icons.schedule,
                          size: 16, color: AppColors.primary),
                      const SizedBox(width: 8),
                      Text(
                        'SCHEDULED TASKS & AUTOMATIONS',
                        style: AppTypography.caption.copyWith(
                          fontWeight: FontWeight.bold,
                          color: AppColors.primary,
                        ),
                      ),
                    ],
                  ),
                  IconButton(
                    icon: const Icon(Icons.refresh, size: 14),
                    onPressed: _loadScheduledTasks,
                    tooltip: 'Refresh tasks',
                    color: AppColors.textMuted,
                    padding: EdgeInsets.zero,
                    constraints: const BoxConstraints(),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              if (_taskLoadError != null) ...[
                Text(
                  _taskLoadError!,
                  style: AppTypography.caption.copyWith(
                    color: AppColors.danger,
                  ),
                ),
                TextButton.icon(
                  onPressed: _loadScheduledTasks,
                  icon: const Icon(Icons.refresh, size: 14),
                  label: const Text('Retry task refresh'),
                ),
              ] else if (_scheduledTasks.isEmpty)
                Text(
                  'No scheduled background tasks registered. Tell Piertanova to schedule actions (e.g. "Shut down PC at 2 PM" or "Search dinner recipes every day at 3 PM").',
                  style: AppTypography.caption
                      .copyWith(color: AppColors.textMuted),
                )
              else
                ..._scheduledTasks.map((task) {
                  return ScheduledTaskItem(
                    task: task,
                    taskActions: _taskActions,
                    onRefresh: _loadScheduledTasks,
                  );
                }),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildVramMetric(
      {required String label, required String value, required Color color}) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(label,
            style: AppTypography.caption
                .copyWith(fontSize: 10, color: AppColors.textMuted)),
        const SizedBox(height: 2),
        Text(
          value,
          style: AppTypography.monoSmall.copyWith(
            fontWeight: FontWeight.bold,
            color: color,
            fontSize: 11,
          ),
        ),
      ],
    );
  }

  // 4. Advanced Tab
  Widget _buildAdvancedTab() {
    final savedSummon =
        _hotkeyService?.savedSummonHotkey ?? _savedConfig.hotkeySummon;
    final activeSummon = _hotkeyService?.activeSummonHotkey;
    return ListView(
      children: [
        Text('KEYBOARD SHORTCUTS', style: AppTypography.monoSmall),
        const SizedBox(height: 8),
        TextField(
          key: const ValueKey('summon-hotkey-field'),
          controller: _summonHotkeyController,
          decoration: const InputDecoration(
            labelText: 'Global overlay summon binding',
            helperText: 'Use a supported chord, such as Ctrl + Shift + Space.',
            prefixIcon: Icon(Icons.keyboard),
          ),
          onChanged: (value) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(hotkeySummon: value);
            });
          },
        ),
        const SizedBox(height: 6),
        Text('Saved binding: $savedSummon', style: AppTypography.monoSmall),
        Text(
          activeSummon == null
              ? 'Active binding: unavailable'
              : 'Active binding: $activeSummon',
          style: AppTypography.monoSmall.copyWith(
            color: activeSummon == null ? AppColors.warning : AppColors.success,
          ),
        ),
        if (activeSummon == null) ...[
          Text(
            _hotkeyService?.summonError ??
                (_hotkeyService == null
                    ? 'Global hotkey service is unavailable.'
                    : 'Windows has not registered the saved summon shortcut.'),
            style: AppTypography.caption.copyWith(color: AppColors.warning),
          ),
          TextButton.icon(
            onPressed: _isRetryingHotkey || _hotkeyService == null
                ? null
                : _retrySavedSummon,
            icon: _isRetryingHotkey
                ? const SizedBox(
                    width: 14,
                    height: 14,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  )
                : const Icon(Icons.refresh, size: 14),
            label: const Text('Retry saved shortcut'),
          ),
        ],
        if (_hotkeyRetryError != null)
          Text(
            'Shortcut registration failed: $_hotkeyRetryError',
            style: AppTypography.caption.copyWith(color: AppColors.danger),
          ),
        if (_draftConfig.hotkeySummon != savedSummon)
          Text(
            'This draft becomes active only after the new binding registers and the Rust configuration saves.',
            style: AppTypography.caption.copyWith(color: AppColors.textMuted),
          ),
        const SizedBox(height: 12),
        TextField(
          key: const ValueKey('dock-hotkey-field'),
          controller: _dockHotkeyController,
          decoration: const InputDecoration(
            labelText: 'Dock toggle shortcut',
            helperText: 'This shortcut is app-local and uses the saved chord.',
            prefixIcon: Icon(Icons.dock),
          ),
          onChanged: (value) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(hotkeyDock: value);
            });
          },
        ),
      ],
    );
  }

  // 5. Experimental Tab
  Widget _buildExperimentalTab() {
    return ListView(
      children: [
        Container(
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: AppColors.danger.withValues(alpha: 0.12),
            borderRadius: BorderRadius.circular(8),
            border: Border.all(color: AppColors.danger.withValues(alpha: 0.5)),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  const Icon(Icons.warning_amber_rounded,
                      color: AppColors.danger, size: 20),
                  const SizedBox(width: 8),
                  Text('DANGER ZONE: HARDWARE OVERRIDE',
                      style: AppTypography.titleMedium
                          .copyWith(color: AppColors.danger, fontSize: 13)),
                ],
              ),
              const SizedBox(height: 6),
              Text(
                'Overriding the live hardware safe context limit can cause Out-Of-Memory (OOM) GPU kernel panics and abrupt inference termination during long conversations.',
                style: AppTypography.caption.copyWith(color: AppColors.danger),
              ),
            ],
          ),
        ),
        const SizedBox(height: 16),
        SwitchListTile(
          title: const Text('Unlock Experimental Context Limits (>32K)',
              style: AppTypography.bodyRegular),
          subtitle: const Text('Permits selecting 64K and 128K context sizes',
              style: AppTypography.caption),
          value: _draftConfig.allowExperimentalOverride,
          activeThumbColor: AppColors.danger,
          onChanged: (val) {
            setState(() {
              _draftConfig =
                  _draftConfig.copyWith(allowExperimentalOverride: val);
            });
          },
        ),
        const SizedBox(height: 20),
        const Divider(color: AppColors.divider),
        const SizedBox(height: 12),
        Text('EXPERT SYSTEM PROMPT OVERRIDE', style: AppTypography.monoSmall),
        const SizedBox(height: 6),
        Text(
          'Experts only. This prompt is sent to the model on every new turn and can change its behavior, tool use, and safety boundaries.',
          style: AppTypography.caption.copyWith(color: AppColors.warning),
        ),
        const SizedBox(height: 8),
        TextField(
          controller: _systemPromptController,
          maxLines: 8,
          minLines: 4,
          style: AppTypography.monoSmall,
          decoration: const InputDecoration(
            border: OutlineInputBorder(),
            hintText: 'Enter an expert system prompt…',
          ),
          onChanged: (value) {
            _draftConfig = _draftConfig.copyWith(systemPrompt: value);
          },
        ),
      ],
    );
  }
}

/// Production scheduled-task presentation and control boundary.
///
/// The settings dialog supplies the Rust-backed [ScheduledTaskActions]
/// adapter. This widget owns only presentation state for an admitted action;
/// persistence and task execution remain Rust-owned.
class ScheduledTaskItem extends StatefulWidget {
  final ScheduledTaskModel task;
  final ScheduledTaskActions taskActions;
  final Future<void> Function() onRefresh;

  const ScheduledTaskItem({
    super.key,
    required this.task,
    required this.taskActions,
    required this.onRefresh,
  });

  @override
  State<ScheduledTaskItem> createState() => _ScheduledTaskItemState();
}

class _ScheduledTaskItemState extends State<ScheduledTaskItem> {
  late ScheduledTaskModel _task;
  bool _pending = false;
  bool _cancellationRequested = false;
  String? _actionError;
  bool? _retryEnabled;

  @override
  void initState() {
    super.initState();
    _task = widget.task;
  }

  @override
  void didUpdateWidget(covariant ScheduledTaskItem oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.task != widget.task) {
      _task = widget.task;
      if (_isTerminalStatus(widget.task.lastStatus) ||
          _isTerminalStatus(widget.task.lastRunStatus)) {
        _cancellationRequested = false;
      }
    }
  }

  Future<void> _runAction({bool? enabled}) async {
    if (_pending || _cancellationRequested) return;
    setState(() {
      _pending = true;
      _actionError = null;
      _retryEnabled = enabled;
    });

    try {
      final changed = enabled == null
          ? await widget.taskActions.cancelScheduledTask(_task.id)
          : await widget.taskActions.setScheduledTaskEnabled(_task.id, enabled);
      if (!changed) {
        throw StateError('Rust did not update the persisted task');
      }
      if (mounted) {
        setState(() {
          if (enabled == null) {
            // The bridge reports that the request was accepted. Keep the
            // persisted card visible until Rust reports an observed terminal
            // state for any active run.
            _cancellationRequested = true;
            _task = _copyTask(_task, enabled: false);
          } else {
            _task = _copyTask(_task, enabled: enabled);
          }
          _retryEnabled = null;
        });
      }
      await widget.onRefresh();
    } catch (error) {
      if (mounted) {
        setState(() {
          _actionError = 'Task action failed: $error';
        });
      }
    } finally {
      if (mounted) {
        setState(() {
          _pending = false;
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final isSystemCmd = _task.taskType == 'system_command';
    final badgeColor = isSystemCmd ? AppColors.toolAccent : AppColors.success;
    final badgeText = isSystemCmd
        ? 'SYSTEM COMMAND (model server not required)'
        : 'AGENTIC PROMPT (AUTO WAKE)';

    return Container(
      margin: const EdgeInsets.only(bottom: 10),
      padding: const EdgeInsets.all(10),
      decoration: BoxDecoration(
        color: AppColors.surfaceElevated,
        borderRadius: BorderRadius.circular(8),
        border: Border.all(color: AppColors.divider),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  _task.description,
                  style: AppTypography.bodyRegular.copyWith(
                    fontWeight: FontWeight.bold,
                    fontSize: 12,
                  ),
                ),
              ),
              Flexible(
                child: Align(
                  alignment: Alignment.centerRight,
                  child: Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                    decoration: BoxDecoration(
                      color: badgeColor.withValues(alpha: 0.15),
                      borderRadius: BorderRadius.circular(4),
                    ),
                    child: Text(
                      badgeText,
                      overflow: TextOverflow.ellipsis,
                      style: AppTypography.monoSmall.copyWith(
                        fontSize: 9,
                        color: badgeColor,
                        fontWeight: FontWeight.bold,
                      ),
                    ),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 6),
          _detail(
            'Schedule: ${_task.scheduleType.toUpperCase()} (${_task.scheduleExpr}) | Status: ${_task.lastStatus ?? (_task.enabled ? "Enabled" : "Paused")}',
          ),
          _detail('Permission: ${_task.permissionPolicy.replaceAll('_', ' ')}'),
          _detail('Next run: ${_formatNextRun(_task)}'),
          _detail('Saved timezone: ${_savedTimezone(_task)}'),
          _detail('Last run: ${_task.lastRunStatus ?? "No run recorded"}'),
          if (_cancellationRequested)
            _detail('Cancellation requested; waiting for Rust run status.'),
          if (_task.needsAttention)
            _detail(
              'Needs attention: ${_task.lastError ?? _task.lastRunStatus ?? 'review required'}',
              color: AppColors.danger,
            ),
          if (_task.lastResult != null && !_task.needsAttention)
            _detail('Last result: ${_task.lastResult}'),
          if (_actionError != null)
            Row(
              children: [
                Expanded(
                  child: _detail(_actionError!, color: AppColors.danger),
                ),
                TextButton(
                  onPressed: _pending
                      ? null
                      : () => _runAction(enabled: _retryEnabled),
                  child: const Text('Retry'),
                ),
              ],
            ),
          const SizedBox(height: 4),
          Row(
            children: [
              Expanded(
                child: Text(
                  'Payload: ${_task.payload}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: AppTypography.monoSmall.copyWith(
                    fontSize: 10,
                    color: AppColors.primary,
                  ),
                ),
              ),
              if (_pending)
                const Tooltip(
                  message: 'Submitting task request',
                  child: SizedBox(
                    width: 15,
                    height: 15,
                    child: CircularProgressIndicator(strokeWidth: 2),
                  ),
                )
              else if (!_cancellationRequested)
                IconButton(
                  icon: Icon(
                    _task.enabled
                        ? Icons.pause_circle_outline
                        : Icons.play_circle_outline,
                    size: 15,
                    color: AppColors.primary,
                  ),
                  onPressed: () => _runAction(enabled: !_task.enabled),
                  tooltip: _task.enabled ? 'Pause Task' : 'Resume Task',
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints(),
                ),
              const SizedBox(width: 8),
              if (!_pending && !_cancellationRequested)
                IconButton(
                  icon: const Icon(Icons.delete_outline,
                      size: 14, color: AppColors.danger),
                  onPressed: _runAction,
                  tooltip: 'Cancel Task',
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints(),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _detail(String text, {Color? color}) => Text(
        text,
        maxLines: 2,
        overflow: TextOverflow.ellipsis,
        style: AppTypography.monoSmall.copyWith(
          fontSize: 10,
          color: color ?? AppColors.textMuted,
        ),
      );

  static String _formatNextRun(ScheduledTaskModel task) {
    if (task.nextRunAt <= 0) return 'Unavailable';
    final local = DateTime.fromMillisecondsSinceEpoch(
      task.nextRunAt * 1000,
      isUtc: true,
    ).toLocal();
    final localZone = local.timeZoneName.isEmpty
        ? 'system local time'
        : 'system local time (${local.timeZoneName})';
    return '${local.toString().substring(0, 16)} ($localZone)';
  }

  static String _savedTimezone(ScheduledTaskModel task) {
    if (!task.scheduleExpr.startsWith('TZ=')) return 'system local time';
    final separator = task.scheduleExpr.indexOf(';');
    if (separator <= 3) return 'system local time';
    return task.scheduleExpr.substring(3, separator);
  }

  static bool _isTerminalStatus(String? status) => const {
        'success',
        'failed',
        'cancelled',
        'needs_attention',
        'needs-attention',
        'needs-review',
        'review_required',
        'uncertain',
        'cleanup-uncertain',
        'complete',
        'completed',
      }.contains(status?.toLowerCase());

  static ScheduledTaskModel _copyTask(
    ScheduledTaskModel task, {
    required bool enabled,
  }) =>
      ScheduledTaskModel(
        id: task.id,
        taskType: task.taskType,
        scheduleType: task.scheduleType,
        scheduleExpr: task.scheduleExpr,
        nextRunAt: task.nextRunAt,
        payload: task.payload,
        description: task.description,
        enabled: enabled,
        createdAt: task.createdAt,
        lastRunAt: task.lastRunAt,
        lastStatus: task.lastStatus,
        runCount: task.runCount,
        maxRuns: task.maxRuns,
        permissionPolicy: task.permissionPolicy,
        lastRunStatus: task.lastRunStatus,
        lastResult: task.lastResult,
        lastError: task.lastError,
        lastTranscriptRef: task.lastTranscriptRef,
        needsAttention: task.needsAttention,
      );
}
