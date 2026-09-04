import 'package:flutter/material.dart';
import 'package:piertanova/data/models/hardware_model.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';

/// Dynamic hardware-aware Safe Context Length Slider.
class SafeSlider extends StatelessWidget {
  final int value;
  final HardwareProfile hardwareProfile;
  final bool allowExperimentalOverride;
  final ValueChanged<int> onChanged;

  const SafeSlider({
    super.key,
    required this.value,
    required this.hardwareProfile,
    this.allowExperimentalOverride = false,
    required this.onChanged,
  });

  @override
  Widget build(BuildContext context) {
    if ((!hardwareProfile.telemetryAvailable ||
            hardwareProfile.safeContextSteps.isEmpty) &&
        !allowExperimentalOverride) {
      return Text(
        'Context safety limits are unavailable until live GPU and model telemetry are detected.',
        style: AppTypography.caption.copyWith(color: AppColors.warning),
      );
    }

    final safeSteps = hardwareProfile.safeContextSteps;
    final allAvailableSteps = allowExperimentalOverride
        ? [4096, 8192, 16384, 32768, 65536, 131072]
        : safeSteps;

    // Combine the Rust-reported model footprint with the selected KV cache
    // estimate. The model footprint is supplied by the live hardware profile.
    final kvCacheMb = (value * 50) ~/ 1024;
    final totalVramMb = hardwareProfile.modelWeightMb + kvCacheMb;
    final isOverSafeLimit = value > hardwareProfile.safeLimit;

    // Find nearest step index
    int selectedIndex = allAvailableSteps.indexOf(value);
    if (selectedIndex == -1) {
      selectedIndex =
          (allAvailableSteps.length - 1).clamp(0, allAvailableSteps.length - 1);
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        // Header with tokens and VRAM estimate
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            Row(
              children: [
                Text(
                  '${HardwareProfile.formatTokens(value)} Context',
                  style: AppTypography.titleMedium.copyWith(
                    color:
                        isOverSafeLimit ? AppColors.danger : AppColors.primary,
                  ),
                ),
                if (value == hardwareProfile.defaultContext) ...[
                  const SizedBox(width: 8),
                  Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                    decoration: BoxDecoration(
                      color: AppColors.primaryGlow,
                      borderRadius: BorderRadius.circular(4),
                    ),
                    child: Text('RECOMMENDED',
                        style: AppTypography.monoSmall
                            .copyWith(color: AppColors.primary)),
                  ),
                ],
                if (value == hardwareProfile.safeLimit && !isOverSafeLimit) ...[
                  const SizedBox(width: 8),
                  Container(
                    padding:
                        const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                    decoration: BoxDecoration(
                      color: AppColors.surfaceHover,
                      borderRadius: BorderRadius.circular(4),
                    ),
                    child: Text('SAFE MAX', style: AppTypography.monoSmall),
                  ),
                ],
              ],
            ),
            Text(
              '~$totalVramMb MB / ${hardwareProfile.vramTotalMb} MB VRAM',
              style: AppTypography.monoSmall.copyWith(
                color: totalVramMb > hardwareProfile.vramTotalMb
                    ? AppColors.danger
                    : AppColors.textMuted,
              ),
            ),
          ],
        ),
        const SizedBox(height: 12),

        // Stepped Slider
        SliderTheme(
          data: SliderTheme.of(context).copyWith(
            activeTrackColor:
                isOverSafeLimit ? AppColors.danger : AppColors.primary,
            inactiveTrackColor: AppColors.surfaceHover,
            thumbColor: isOverSafeLimit ? AppColors.danger : AppColors.primary,
            overlayColor:
                (isOverSafeLimit ? AppColors.danger : AppColors.primary)
                    .withValues(alpha: 0.2),
            tickMarkShape: const RoundSliderTickMarkShape(tickMarkRadius: 3),
            activeTickMarkColor: Colors.white,
            inactiveTickMarkColor: AppColors.border,
          ),
          child: Slider(
            value: selectedIndex.toDouble(),
            min: 0,
            max: (allAvailableSteps.length - 1).toDouble(),
            divisions: allAvailableSteps.length - 1,
            onChanged: (val) {
              final newStep = allAvailableSteps[val.round()];
              onChanged(newStep);
            },
          ),
        ),

        // Step Labels
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 10),
          child: Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: allAvailableSteps.map((step) {
              final isStepSelected = step == value;
              final isStepExceeding = step > hardwareProfile.safeLimit;
              return Text(
                HardwareProfile.formatTokens(step),
                style: AppTypography.monoSmall.copyWith(
                  fontWeight:
                      isStepSelected ? FontWeight.bold : FontWeight.normal,
                  color: isStepExceeding
                      ? AppColors.danger
                      : (isStepSelected
                          ? AppColors.primary
                          : AppColors.textSubtle),
                ),
              );
            }).toList(),
          ),
        ),

        // Warning Banner if user selected beyond safe limit
        if (isOverSafeLimit) ...[
          const SizedBox(height: 12),
          Container(
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: AppColors.danger.withValues(alpha: 0.12),
              borderRadius: BorderRadius.circular(8),
              border:
                  Border.all(color: AppColors.danger.withValues(alpha: 0.5)),
            ),
            child: Row(
              children: [
                const Icon(Icons.warning_amber_rounded,
                    color: AppColors.danger, size: 20),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    'Experimental context length exceeding safe limit (>32K) can cause GPU driver hangs and Out-Of-Memory (OOM) crashes on 6 GB VRAM.',
                    style:
                        AppTypography.caption.copyWith(color: AppColors.danger),
                  ),
                ),
              ],
            ),
          ),
        ],
      ],
    );
  }
}
