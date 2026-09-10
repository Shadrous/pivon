import 'dart:async';

import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/data/services/window_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/safe_slider.dart';
import 'package:piertanova/ui/features/settings/widgets/data_privacy_settings.dart';
import 'package:piertanova/ui/features/settings/widgets/debug_settings.dart';
import 'package:piertanova/ui/features/settings/widgets/trust_graph_settings.dart';

/// Layered Settings Dialog with General, Hardware, Daemon & Sleep, Advanced, and Experimental tabs.
class SettingsDialog extends StatefulWidget {
  final PiertanovaConfig config;
  final HardwareProfile hardwareProfile;
  final Future<void> Function(PiertanovaConfig) onSave;
  final VoidCallback? onClose;
  final bool isOverlay;

  const SettingsDialog({
    super.key,
    required this.config,
    required this.hardwareProfile,
    required this.onSave,
    this.onClose,
    this.isOverlay = false,
  });

  @override
  State<SettingsDialog> createState() => _SettingsDialogState();
}

class _SettingsDialogState extends State<SettingsDialog>
    with SingleTickerProviderStateMixin {
  late TabController _tabController;
  late PiertanovaConfig _draftConfig;
  List<String> _availableModels = [];
  String? _modelScanError;
  VramSnapshotModel _vramSnapshot = const VramSnapshotModel();
  List<ScheduledTaskModel> _scheduledTasks = [];
  bool _isSleeping = false;
  bool _isModelLoaded = false;
  String _lifecycleState = 'unloaded';
  String? _storageError;
  String? _lastTransitionStatus;
  Timer? _vramRefreshTimer;
  late final TextEditingController _systemPromptController;

  @override
  void initState() {
    super.initState();
    _tabController = TabController(length: 8, vsync: this);
    _draftConfig = widget.config;
    _systemPromptController =
        TextEditingController(text: _draftConfig.systemPrompt);
    _loadModels();
    _refreshVramSnapshot();
    _vramRefreshTimer = Timer.periodic(
      const Duration(seconds: 2),
      (_) => _refreshVramSnapshot(),
    );
    _loadScheduledTasks();
  }

  Future<void> _loadModels() async {
    try {
      final models = await RustBridgeService().scanAvailableModels();
      if (mounted) {
        setState(() {
          _availableModels = models;
          _modelScanError = null;
          if (!_availableModels.contains(_draftConfig.modelFile) &&
              _availableModels.isNotEmpty) {
            _draftConfig =
                _draftConfig.copyWith(modelFile: _availableModels.first);
          }
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _availableModels = [];
          _modelScanError = 'Could not scan the model folder: $error';
        });
      }
    }
  }

  Future<void> _loadScheduledTasks() async {
    final tasks = await RustBridgeService().listScheduledTasks();
    if (mounted) {
      setState(() {
        _scheduledTasks = tasks;
      });
    }
  }

  Future<void> _cancelTask(String taskId) async {
    await RustBridgeService().cancelScheduledTask(taskId);
    await _loadScheduledTasks();
  }

  Future<void> _refreshVramSnapshot() async {
    final status = await RustBridgeService().getSystemStatus();
    final snap = await RustBridgeService().getVramSnapshot();
    if (mounted) {
      setState(() {
        _vramSnapshot = snap;
        _isSleeping = status.isSleeping;
        _isModelLoaded = status.isModelLoaded;
        _lifecycleState = status.lifecycleState;
        _storageError = status.storageError;
      });
    }
  }

  Future<void> _sleepNow() async {
    try {
      final ms = await RustBridgeService().triggerSleep();
      await _refreshVramSnapshot();
      if (mounted) {
        setState(() {
          _lastTransitionStatus = _isSleeping
              ? 'Model unloaded in $ms ms (VRAM state requires a fresh telemetry sample)'
              : 'Unload completed, but the engine is still active';
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _lastTransitionStatus = 'Unload failed: $error';
        });
      }
    }
  }

  Future<void> _wakeNow() async {
    try {
      final ms = await RustBridgeService().triggerWake();
      await _refreshVramSnapshot();
      if (mounted) {
        setState(() {
          _lastTransitionStatus = _isModelLoaded
              ? 'Model resumed in $ms ms (Ready for inference)'
              : 'Load completed, but the engine is not active';
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _lastTransitionStatus = 'Load failed: $error';
        });
      }
    }
  }

  @override
  void dispose() {
    _vramRefreshTimer?.cancel();
    _systemPromptController.dispose();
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
                        color: _isSleeping
                            ? AppColors.warning.withValues(alpha: 0.15)
                            : AppColors.success.withValues(alpha: 0.15),
                        borderRadius: BorderRadius.circular(12),
                        border: Border.all(
                          color: _isSleeping
                              ? AppColors.warning
                              : AppColors.success,
                          width: 1,
                        ),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            _isSleeping ? Icons.bedtime_outlined : Icons.bolt,
                            size: 12,
                            color: _isSleeping
                                ? AppColors.warning
                                : AppColors.success,
                          ),
                          const SizedBox(width: 4),
                          Text(
                            _isSleeping
                                ? 'UNLOADED (telemetry sampled separately)'
                                : 'ACTIVE (live VRAM telemetry)',
                            style: AppTypography.monoSmall.copyWith(
                              fontSize: 10,
                              color: _isSleeping
                                  ? AppColors.warning
                                  : AppColors.success,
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
                  onPressed: _dismiss,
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
            tabs: const [
              Tab(text: 'GENERAL'),
              Tab(text: 'HARDWARE & MODEL'),
              Tab(text: 'DAEMON & SLEEP'),
              Tab(text: 'SEARCH & TRUST'),
              Tab(text: 'DATA & PRIVACY'),
              Tab(text: 'ADVANCED'),
              Tab(text: 'EXPERIMENTAL'),
              Tab(text: 'DEBUG'),
            ],
          ),
          const SizedBox(height: 16),

          // Tab Views
          Expanded(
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
              ],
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
                onPressed: _dismiss,
                child: const Text('Cancel',
                    style: TextStyle(color: AppColors.textMuted)),
              ),
              const SizedBox(width: 12),
              ElevatedButton(
                onPressed: () async {
                  try {
                    await widget.onSave(_draftConfig);
                    await RustBridgeService().setAutostart(
                      enabled: _draftConfig.daemon.autostartOnBoot ||
                          _draftConfig.startWithWindows,
                      startMinimized: _draftConfig.daemon.startMinimized,
                    );
                    if (mounted) _dismiss();
                  } catch (error) {
                    if (mounted) {
                      ScaffoldMessenger.of(context).showSnackBar(
                        SnackBar(
                          content: Text('Could not apply settings: $error'),
                          backgroundColor: AppColors.danger,
                        ),
                      );
                    }
                  }
                },
                style: ElevatedButton.styleFrom(
                  backgroundColor: AppColors.primary,
                  foregroundColor: AppColors.background,
                  padding:
                      const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
                  shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(8)),
                ),
                child: const Text('Save & Apply',
                    style: TextStyle(fontWeight: FontWeight.bold)),
              ),
            ],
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
        SwitchListTile(
          title: const Text('Start with Windows (Minimized)',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
              'Automatically launch Piertanova in the system tray when Windows starts',
              style: AppTypography.caption),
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
                child: Text('Reasoning depth', style: AppTypography.bodyRegular),
              ),
              DropdownButton<int>(
                value: _draftConfig.thinkingLevel < 1
                    ? 1
                    : (_draftConfig.thinkingLevel > 3
                        ? 3
                        : _draftConfig.thinkingLevel),
                dropdownColor: AppColors.surfaceElevated,
                style: AppTypography.caption.copyWith(
                    color: AppColors.textPrimary,
                    fontWeight: FontWeight.bold),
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
        SwitchListTile(
          title: const Text('Human-in-the-Loop Confirmation',
              style: AppTypography.bodyRegular),
          subtitle: const Text(
              'Require confirmation before executing mutating file/shell tools',
              style: AppTypography.caption),
          value: _draftConfig.requireToolConfirmation,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig =
                  _draftConfig.copyWith(requireToolConfirmation: val);
            });
          },
        ),
      ],
    );
  }

  // 2. Hardware & Model Tab
  Widget _buildHardwareTab() {
    return ListView(
      children: [
        Text('GPU: ${widget.hardwareProfile.gpuName}',
            style: AppTypography.monoSmall.copyWith(color: AppColors.primary)),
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
              Text('ACTIVE INFERENCE MODEL (.GGUF)',
                  style: AppTypography.caption.copyWith(
                      fontWeight: FontWeight.bold, color: AppColors.primary)),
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
                          value:
                              _availableModels.contains(_draftConfig.modelFile)
                                  ? _draftConfig.modelFile
                                  : (_availableModels.isNotEmpty
                                      ? _availableModels.first
                                      : null),
                          isExpanded: true,
                          dropdownColor: AppColors.surfaceElevated,
                          style: AppTypography.monoSmall.copyWith(
                              color: AppColors.textPrimary, fontSize: 11),
                          items: _availableModels.map((m) {
                            return DropdownMenuItem<String>(
                              value: m,
                              child: Text(m,
                                  maxLines: 1, overflow: TextOverflow.ellipsis),
                            );
                          }).toList(),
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
          hardwareProfile: widget.hardwareProfile,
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
                'Lifecycle: $_lifecycleState',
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
                    style: AppTypography.caption
                        .copyWith(color: AppColors.danger),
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
                  Column(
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
                        _isSleeping
                            ? 'Engine is unloaded. The monitor reports system VRAM independently.'
                            : _isModelLoaded
                                ? 'Engine is loaded in VRAM. Auto-wakes on new prompts.'
                                : 'Engine is stopped. It will load on demand or when you press Load Model.',
                        style: AppTypography.caption
                            .copyWith(fontSize: 11, color: AppColors.textMuted),
                      ),
                    ],
                  ),
                  if (_isSleeping || !_isModelLoaded)
                    ElevatedButton.icon(
                      onPressed: _wakeNow,
                      icon: const Icon(Icons.bolt, size: 14),
                      label: Text(_isSleeping ? 'Start Model' : 'Load Model'),
                      style: ElevatedButton.styleFrom(
                        backgroundColor: AppColors.success,
                        foregroundColor: AppColors.background,
                        padding: const EdgeInsets.symmetric(
                            horizontal: 12, vertical: 8),
                      ),
                    )
                  else
                    ElevatedButton.icon(
                      onPressed: _sleepNow,
                      icon: const Icon(Icons.bedtime_outlined, size: 14),
                      label: const Text('Unload Model'),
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
                  style: AppTypography.monoSmall
                      .copyWith(fontSize: 10, color: AppColors.success),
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
          subtitle: const Text(
            'Launch in the background without opening the main window (--minimized)',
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
              if (_scheduledTasks.isEmpty)
                Text(
                  'No scheduled background tasks registered. Tell Piertanova to schedule actions (e.g. "Shut down PC at 2 PM" or "Search dinner recipes every day at 3 PM").',
                  style: AppTypography.caption
                      .copyWith(color: AppColors.textMuted),
                )
              else
                ..._scheduledTasks.map((task) {
                  final isSystemCmd = task.taskType == 'system_command';
                  final badgeColor =
                      isSystemCmd ? AppColors.toolAccent : AppColors.success;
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
                          mainAxisAlignment: MainAxisAlignment.spaceBetween,
                          children: [
                            Expanded(
                              child: Text(
                                task.description,
                                style: AppTypography.bodyRegular.copyWith(
                                  fontWeight: FontWeight.bold,
                                  fontSize: 12,
                                ),
                              ),
                            ),
                            Container(
                              padding: const EdgeInsets.symmetric(
                                  horizontal: 6, vertical: 2),
                              decoration: BoxDecoration(
                                color: badgeColor.withValues(alpha: 0.15),
                                borderRadius: BorderRadius.circular(4),
                              ),
                              child: Text(
                                badgeText,
                                style: AppTypography.monoSmall.copyWith(
                                  fontSize: 9,
                                  color: badgeColor,
                                  fontWeight: FontWeight.bold,
                                ),
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: 6),
                        Text(
                          'Schedule: ${task.scheduleType.toUpperCase()} (${task.scheduleExpr}) | Status: ${task.lastStatus ?? "Ready"}',
                          style: AppTypography.monoSmall.copyWith(
                              fontSize: 10, color: AppColors.textSecondary),
                        ),
                        const SizedBox(height: 4),
                        Row(
                          mainAxisAlignment: MainAxisAlignment.spaceBetween,
                          children: [
                            Expanded(
                              child: Text(
                                'Payload: ${task.payload}',
                                style: AppTypography.monoSmall.copyWith(
                                    fontSize: 10, color: AppColors.primary),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            IconButton(
                              icon: const Icon(Icons.delete_outline,
                                  size: 14, color: AppColors.danger),
                              onPressed: () => _cancelTask(task.id),
                              tooltip: 'Cancel Task',
                              padding: EdgeInsets.zero,
                              constraints: const BoxConstraints(),
                            ),
                          ],
                        ),
                      ],
                    ),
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
    return ListView(
      children: [
        Text('GLOBAL HOTKEYS', style: AppTypography.monoSmall),
        const SizedBox(height: 8),
        ListTile(
          title: const Text('Overlay Summon Hotkey',
              style: AppTypography.bodyRegular),
          subtitle: Text(_draftConfig.hotkeySummon,
              style:
                  AppTypography.monoSmall.copyWith(color: AppColors.primary)),
          trailing:
              const Icon(Icons.keyboard, size: 18, color: AppColors.textMuted),
        ),
        ListTile(
          title: const Text('Toggle Docked Workspace',
              style: AppTypography.bodyRegular),
          subtitle: Text(_draftConfig.hotkeyDock,
              style:
                  AppTypography.monoSmall.copyWith(color: AppColors.primary)),
          trailing:
              const Icon(Icons.keyboard, size: 18, color: AppColors.textMuted),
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
