import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import 'package:piertanova/data/services/rust_bridge_service.dart';
import 'package:piertanova/ui/core/theme/app_colors.dart';
import 'package:piertanova/ui/core/theme/app_typography.dart';
import 'package:piertanova/ui/core/widgets/safe_slider.dart';

/// Layered Settings Dialog with General, Hardware, Advanced, and Experimental tabs.
class SettingsDialog extends StatefulWidget {
  final PiertanovaConfig config;
  final HardwareProfile hardwareProfile;
  final ValueChanged<PiertanovaConfig> onSave;

  const SettingsDialog({
    super.key,
    required this.config,
    required this.hardwareProfile,
    required this.onSave,
  });

  @override
  State<SettingsDialog> createState() => _SettingsDialogState();
}

class _SettingsDialogState extends State<SettingsDialog>
    with SingleTickerProviderStateMixin {
  late TabController _tabController;
  late PiertanovaConfig _draftConfig;
  List<String> _availableModels = [];

  @override
  void initState() {
    super.initState();
    _tabController = TabController(length: 4, vsync: this);
    _draftConfig = widget.config;
    _loadModels();
  }

  Future<void> _loadModels() async {
    final models = await RustBridgeService().scanAvailableModels();
    if (mounted) {
      setState(() {
        _availableModels = models;
        if (!_availableModels.contains(_draftConfig.modelFile) && _availableModels.isNotEmpty) {
          _draftConfig = _draftConfig.copyWith(modelFile: _availableModels.first);
        }
      });
    }
  }

  @override
  void dispose() {
    _tabController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return Dialog(
      backgroundColor: AppColors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: const BorderSide(color: AppColors.border, width: 1.2),
      ),
      child: Container(
        width: 680,
        height: 580,
        padding: const EdgeInsets.all(20),
        child: Column(
          children: [
            // Title & Tab Bar Header
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Text('SETTINGS', style: AppTypography.titleLarge),
                IconButton(
                  icon: const Icon(Icons.close, size: 18),
                  onPressed: () => Navigator.of(context).pop(),
                  color: AppColors.textMuted,
                ),
              ],
            ),
            const SizedBox(height: 8),

            // Tab Bar
            TabBar(
              controller: _tabController,
              indicatorColor: AppColors.primary,
              labelColor: AppColors.primary,
              unselectedLabelColor: AppColors.textMuted,
              labelStyle: AppTypography.caption.copyWith(fontWeight: FontWeight.bold),
              tabs: const [
                Tab(text: 'GENERAL'),
                Tab(text: 'HARDWARE & MODEL'),
                Tab(text: 'ADVANCED'),
                Tab(text: 'EXPERIMENTAL'),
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
                  _buildAdvancedTab(),
                  _buildExperimentalTab(),
                ],
              ),
            ),

            const Divider(color: AppColors.divider),
            const SizedBox(height: 10),

            // Footer Actions
            Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                TextButton(
                  onPressed: () => Navigator.of(context).pop(),
                  child: const Text('Cancel', style: TextStyle(color: AppColors.textMuted)),
                ),
                const SizedBox(width: 8),
                ElevatedButton(
                  onPressed: () {
                    widget.onSave(_draftConfig);
                    Navigator.of(context).pop();
                  },
                  style: ElevatedButton.styleFrom(
                    backgroundColor: AppColors.primary,
                    foregroundColor: Colors.white,
                  ),
                  child: const Text('Save Changes'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  // 1. General Tab
  Widget _buildGeneralTab() {
    return ListView(
      children: [
        SwitchListTile(
          title: const Text('Start with Windows (Minimized)', style: AppTypography.bodyRegular),
          subtitle: const Text('Automatically launch Piertanova in the system tray when Windows starts', style: AppTypography.caption),
          value: _draftConfig.startWithWindows,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(startWithWindows: val);
            });
          },
        ),
        const SizedBox(height: 10),
        ListTile(
          title: const Text('Sidebar Auto-Latch Position', style: AppTypography.bodyRegular),
          subtitle: const Text('When sending a prompt in Bar mode, smoothly latch the companion to your screen edge', style: AppTypography.caption),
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
                style: AppTypography.caption.copyWith(color: AppColors.textPrimary, fontWeight: FontWeight.bold),
                items: const [
                  DropdownMenuItem(value: 'right', child: Text('Right Edge (Default)')),
                  DropdownMenuItem(value: 'left', child: Text('Left Edge')),
                  DropdownMenuItem(value: 'never', child: Text('Never (Centered Floating)')),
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
          title: const Text('Thinking / Reasoning Mode', style: AppTypography.bodyRegular),
          subtitle: const Text('Allow model to plan and ponder before generating code', style: AppTypography.caption),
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
          title: const Text('Internet / Web Search Tools', style: AppTypography.bodyRegular),
          subtitle: const Text('Enable web research and remote documentation querying', style: AppTypography.caption),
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
          title: const Text('Human-in-the-Loop Confirmation', style: AppTypography.bodyRegular),
          subtitle: const Text('Require confirmation before executing mutating file/shell tools', style: AppTypography.caption),
          value: _draftConfig.requireToolConfirmation,
          activeThumbColor: AppColors.primary,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(requireToolConfirmation: val);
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
        Text('GPU: ${widget.hardwareProfile.gpuName}', style: AppTypography.monoSmall.copyWith(color: AppColors.primary)),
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
              Text('ACTIVE INFERENCE MODEL (.GGUF)', style: AppTypography.caption.copyWith(fontWeight: FontWeight.bold, color: AppColors.primary)),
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
                          value: _availableModels.contains(_draftConfig.modelFile)
                              ? _draftConfig.modelFile
                              : (_availableModels.isNotEmpty ? _availableModels.first : null),
                          isExpanded: true,
                          dropdownColor: AppColors.surfaceElevated,
                          style: AppTypography.monoSmall.copyWith(color: AppColors.textPrimary, fontSize: 11),
                          items: _availableModels.map((m) {
                            return DropdownMenuItem<String>(
                              value: m,
                              child: Text(m, maxLines: 1, overflow: TextOverflow.ellipsis),
                            );
                          }).toList(),
                          onChanged: (val) {
                            if (val != null) {
                              setState(() {
                                _draftConfig = _draftConfig.copyWith(modelFile: val);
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
                    label: const Text('Open Folder', style: TextStyle(fontSize: 11)),
                    style: ElevatedButton.styleFrom(
                      backgroundColor: AppColors.surfaceElevated,
                      foregroundColor: AppColors.textPrimary,
                      side: const BorderSide(color: AppColors.divider),
                      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 12),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              Text(
                'Drop .gguf models directly into data/models/. Multimodal vision projectors (mmproj) can be dropped into data/models/ or data/models/mmproj/.',
                style: AppTypography.caption.copyWith(fontSize: 10, color: AppColors.textMuted),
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
        Text('Sampling Temperature (${_draftConfig.temperature})', style: AppTypography.caption),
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

  // 3. Advanced Tab
  Widget _buildAdvancedTab() {
    return ListView(
      children: [
        Text('GLOBAL HOTKEYS', style: AppTypography.monoSmall),
        const SizedBox(height: 8),
        ListTile(
          title: const Text('Overlay Summon Hotkey', style: AppTypography.bodyRegular),
          subtitle: Text(_draftConfig.hotkeySummon, style: AppTypography.monoSmall.copyWith(color: AppColors.primary)),
          trailing: const Icon(Icons.keyboard, size: 18, color: AppColors.textMuted),
        ),
        ListTile(
          title: const Text('Toggle Docked Workspace', style: AppTypography.bodyRegular),
          subtitle: Text(_draftConfig.hotkeyDock, style: AppTypography.monoSmall.copyWith(color: AppColors.primary)),
          trailing: const Icon(Icons.keyboard, size: 18, color: AppColors.textMuted),
        ),
        const SizedBox(height: 12),
        const Divider(color: AppColors.divider),
        const SizedBox(height: 12),
        Text('SYSTEM PERSONA PROMPT', style: AppTypography.monoSmall),
        const SizedBox(height: 8),
        TextField(
          controller: TextEditingController(text: _draftConfig.systemPrompt),
          maxLines: 4,
          style: AppTypography.monoSmall,
          decoration: const InputDecoration(
            border: OutlineInputBorder(),
          ),
          onChanged: (val) {
            _draftConfig = _draftConfig.copyWith(systemPrompt: val);
          },
        ),
      ],
    );
  }

  // 4. Experimental Tab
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
                  const Icon(Icons.warning_amber_rounded, color: AppColors.danger, size: 20),
                  const SizedBox(width: 8),
                  Text('DANGER ZONE: HARDWARE OVERRIDE', style: AppTypography.titleMedium.copyWith(color: AppColors.danger, fontSize: 13)),
                ],
              ),
              const SizedBox(height: 6),
              Text(
                'Overriding safe context limits (>32K on 6 GB VRAM) can cause Out-Of-Memory (OOM) GPU kernel panics and abrupt inference termination during long conversations.',
                style: AppTypography.caption.copyWith(color: AppColors.danger),
              ),
            ],
          ),
        ),
        const SizedBox(height: 16),
        SwitchListTile(
          title: const Text('Unlock Experimental Context Limits (>32K)', style: AppTypography.bodyRegular),
          subtitle: const Text('Permits selecting 64K and 128K context sizes', style: AppTypography.caption),
          value: _draftConfig.allowExperimentalOverride,
          activeThumbColor: AppColors.danger,
          onChanged: (val) {
            setState(() {
              _draftConfig = _draftConfig.copyWith(allowExperimentalOverride: val);
            });
          },
        ),
      ],
    );
  }
}
