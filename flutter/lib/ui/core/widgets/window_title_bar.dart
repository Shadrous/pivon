import 'package:flutter/material.dart';
import 'package:piertanova/data/services/window_service.dart';
import '../theme/app_colors.dart';
import '../theme/app_typography.dart';
import 'piertanova_logo.dart';

/// Draggable custom title bar for desktop window overlay.
class WindowTitleBar extends StatelessWidget {
  final OverlayMode currentMode;
  final ValueChanged<OverlayMode> onModeChanged;
  final VoidCallback onOpenSettings;
  final VoidCallback? onClose;

  const WindowTitleBar({
    super.key,
    required this.currentMode,
    required this.onModeChanged,
    required this.onOpenSettings,
    this.onClose,
  });

  @override
  Widget build(BuildContext context) {
    return Container(
      height: 36,
      padding: const EdgeInsets.symmetric(horizontal: 10),
      decoration: const BoxDecoration(
        color: AppColors.surface,
        border: Border(bottom: BorderSide(color: AppColors.divider, width: 1)),
      ),
      child: Row(
        children: [
          // 1. Draggable Logo + Title
          GestureDetector(
            behavior: HitTestBehavior.opaque,
            onPanStart: (_) => WindowService().startDrag(),
            onDoubleTap: () => WindowService().maximizeOrRestore(),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                const PiertanovaLogo(size: 16),
                const SizedBox(width: 8),
                Text(
                  'PIERTANOVA',
                  style: AppTypography.caption.copyWith(
                    fontWeight: FontWeight.bold,
                    letterSpacing: 1.2,
                    color: AppColors.textPrimary,
                  ),
                ),
                const SizedBox(width: 8),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 1.5),
                  decoration: BoxDecoration(
                    color: AppColors.primaryGlow,
                    borderRadius: BorderRadius.circular(3),
                  ),
                  child: Text('LOCAL', style: AppTypography.monoSmall.copyWith(fontSize: 9, color: AppColors.primary)),
                ),
              ],
            ),
          ),

          // 2. Draggable Spacer (Left)
          Expanded(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onPanStart: (_) => WindowService().startDrag(),
              onDoubleTap: () => WindowService().maximizeOrRestore(),
              child: const SizedBox(height: 36),
            ),
          ),

          // 3. Center Mode Switcher Tabs (Direct interactive, zero latency)
          Container(
            height: 24,
            decoration: BoxDecoration(
              color: AppColors.background,
              borderRadius: BorderRadius.circular(6),
              border: Border.all(color: AppColors.border),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                _ModeTab(
                  label: 'Bar',
                  icon: Icons.horizontal_rule,
                  isSelected: currentMode == OverlayMode.inputBar,
                  onTap: () => onModeChanged(OverlayMode.inputBar),
                ),
                _ModeTab(
                  label: 'Work',
                  icon: Icons.chat_bubble_outline,
                  isSelected: currentMode == OverlayMode.working,
                  onTap: () => onModeChanged(OverlayMode.working),
                ),
                _ModeTab(
                  label: 'Dock',
                  icon: Icons.dock,
                  isSelected: currentMode == OverlayMode.docked,
                  onTap: () => onModeChanged(OverlayMode.docked),
                ),
              ],
            ),
          ),

          // 4. Draggable Spacer (Right)
          Expanded(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onPanStart: (_) => WindowService().startDrag(),
              onDoubleTap: () => WindowService().maximizeOrRestore(),
              child: const SizedBox(height: 36),
            ),
          ),

          // 5. Actions (Direct interactive, instant clicks)
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              IconButton(
                icon: const Icon(Icons.settings_outlined, size: 15),
                tooltip: 'Settings',
                onPressed: onOpenSettings,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                color: AppColors.textMuted,
              ),
              const SizedBox(width: 4),
              IconButton(
                icon: const Icon(Icons.remove, size: 15),
                tooltip: 'Minimize',
                onPressed: () => WindowService().minimize(),
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                color: AppColors.textMuted,
              ),
              IconButton(
                icon: const Icon(Icons.crop_square, size: 13),
                tooltip: 'Maximize / Restore',
                onPressed: () => WindowService().maximizeOrRestore(),
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                color: AppColors.textMuted,
              ),
              IconButton(
                icon: const Icon(Icons.close, size: 15),
                tooltip: 'Close',
                onPressed: onClose ?? () => WindowService().close(),
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                color: AppColors.textMuted,
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _ModeTab extends StatelessWidget {
  final String label;
  final IconData icon;
  final bool isSelected;
  final VoidCallback onTap;

  const _ModeTab({
    required this.label,
    required this.icon,
    required this.isSelected,
    required this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(5),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8),
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: isSelected ? AppColors.surfaceElevated : Colors.transparent,
          borderRadius: BorderRadius.circular(5),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              icon,
              size: 11,
              color: isSelected ? AppColors.primary : AppColors.textMuted,
            ),
            const SizedBox(width: 4),
            Text(
              label,
              style: AppTypography.caption.copyWith(
                fontSize: 10,
                color: isSelected ? AppColors.textPrimary : AppColors.textMuted,
                fontWeight: isSelected ? FontWeight.w600 : FontWeight.normal,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
