import 'package:flutter/material.dart';
import 'package:piertanova/data/models/config_model.dart';
import 'package:piertanova/data/models/hardware_model.dart';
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

  @override
  void initState() {
    super.initState();
    _tabController = TabController(length: 4, vsync: this);
    _draftConfig = widget.config;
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
        height: 560,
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
          title: const Text('Thinking / Reasoning Mode', style: AppTypography.bodyRegular),
          subtitle: const Text('Allow model to plan and ponder before generating code', style: AppTypography.caption),
          value: !_draftConfig.disableThinking,
          activeColor: AppColors.primary,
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
          activeColor: AppColors.primary,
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
          activeColor: AppColors.primary,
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
            color: AppColors.danger.withOpacity(0.12),
            borderRadius: BorderRadius.circular(8),
            border: Border.all(color: AppColors.danger.withOpacity(0.5)),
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
          activeColor: AppColors.danger,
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
